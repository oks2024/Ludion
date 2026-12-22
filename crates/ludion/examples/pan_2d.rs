//! A 2D map view over a pixel-art tilemap: arrow keys or WASD, the cursor at the window's edge, a
//! right drag, the wheel stepping through whole pixel scales toward the cursor, `R` gliding to show a
//! room, `M` cutting to the whole map and `G` gliding until a unit is in view. The view stays on the
//! map, except under the HUD panel on the left.
//!
//! The camera carries a `CameraRig` in `pan_xy` mode. Nothing here moves it by hand: the
//! `camera_input` system writes this tick's intents (`add_pan`, `drag_pan`, `glide_pan`, `show_pan`,
//! `place_pan`) and the rig owns the math and the `Camera`'s visible height, so the headless run
//! below is the same code a real game's `main` hosts with `ludion::run(game())`
//! (`ludion docs camera-pan-xy`).
//!
//! The headless `main` drives a scripted run over the engine's real input route and prints the
//! focus, visible height, pixel scale and glide state after each step.
//!
//! ```text
//! cargo run -p ludion --example pan_2d
//! ```

use ludion::prelude::*;
use std::process::ExitCode;

// --- The game (copyable) -------------------------------------------------------------------------

/// The map's size in world units, its lower-left corner at the origin.
pub const MAP: [f32; 2] = [30.0, 18.0];
/// The fraction of the view's width the HUD panel on the left covers.
pub const PANEL: f32 = 0.2;
/// The part of the view the panel leaves free.
pub const FREE: ViewRect = ViewRect {
    min: [PANEL, 0.0],
    max: [1.0, 1.0],
};
/// Where the view starts, `[x, y]`, and its visible height: scale 5 on a 1080 tall screen.
pub const START: [f32; 2] = [9.0, 9.0];
pub const START_HEIGHT: f32 = 13.5;
/// The room `R` shows.
pub const ROOM_MIN: [f32; 2] = [17.0, 7.0];
pub const ROOM_MAX: [f32; 2] = [29.0, 16.0];
/// The unit `G` brings into view.
pub const UNIT: [f32; 2] = [27.5, 3.0];
/// The cursor-to-edge margin that pans, in canvas units (the UI's 1080-tall reference canvas).
pub const EDGE_MARGIN: f32 = 24.0;

pub fn game() -> EngineBuilder {
    Engine::builder()
        .project_root(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../examples/gallery"
        ))
        .system("camera_input", camera_input)
}

/// Writes this tick's pan intents on the rig: the starting view, keys plus the screen edge, a right
/// drag, the wheel, and `R`, `M` and `G`.
fn camera_input(world: &mut World, _ctx: &SystemCtx) {
    // The rig is a component of the same world, so the input is read out of it first.
    let Some(input) = world.resource::<InputState>().cloned() else {
        return;
    };
    let extent = world
        .resource::<RenderExtent>()
        .map_or((1920, 1080), |extent| extent.size());
    let Some(id) = world.query_ids::<(&CameraRig,)>().map(|(id, _)| id).next() else {
        return;
    };
    let Ok(Some(rig)) = world.get_mut::<CameraRig>(id) else {
        return;
    };
    // A fresh rig has no focus yet. A restored one keeps the view it was saved with.
    if rig.state.pan_focus.is_none() {
        place_pan(rig, START, Some(START_HEIGHT));
    }
    let axis = |plus: Key, minus: Key| {
        f32::from(u8::from(input.is_held(plus))) - f32::from(u8::from(input.is_held(minus)))
    };
    let edge = edge_pan_stick(&input, extent, EDGE_MARGIN);
    let right = axis(Key::D, Key::A) + axis(Key::Right, Key::Left) + edge[0];
    let up = axis(Key::W, Key::S) + axis(Key::Up, Key::Down) + edge[1];
    add_pan(rig, right, up);
    let mouse = input.mouse();
    if mouse.is_held(MouseButton::Right) && mouse.position_seen() {
        drag_pan(rig, mouse.position());
    }
    // A game with UI passes `ui_pointer_step`'s `wheel_consumed` here, so a wheel over a list does
    // not also zoom the view.
    wheel_zoom_pan(rig, &input, false);
    if input.was_pressed(Key::R) {
        show_pan(rig, ROOM_MIN, ROOM_MAX, FREE, PanTravel::Glide);
    }
    if input.was_pressed(Key::M) {
        show_pan(rig, [0.0, 0.0], MAP, FREE, PanTravel::Cut);
    }
    if input.was_pressed(Key::G) {
        glide_pan(rig, UNIT, FREE);
    }
}

// --- The scene -----------------------------------------------------------------------------------

/// Cells of half a unit: 8 texels at the atlas's 16 per unit.
const CELL: f32 = 0.5;

/// The map as tilemap rows, top row first: a walled field with crates, and the walled room.
fn map_rows() -> Vec<String> {
    let cells = |units: f32| (units / CELL) as usize;
    let (cols, rows) = (cells(MAP[0]), cells(MAP[1]));
    let (left, right) = (cells(ROOM_MIN[0]), cells(ROOM_MAX[0]) - 1);
    let (top, bottom) = (cells(MAP[1] - ROOM_MAX[1]), cells(MAP[1] - ROOM_MIN[1]) - 1);
    (0..rows)
        .map(|row| {
            (0..cols)
                .map(|col| {
                    let in_room = (left..=right).contains(&col) && (top..=bottom).contains(&row);
                    let room_wall = in_room
                        && (col == left || col == right || row == top || row == bottom)
                        && !(col == left && row.abs_diff((top + bottom) / 2) <= 1);
                    if col == 0 || row == 0 || col == cols - 1 || row == rows - 1 || room_wall {
                        '#'
                    } else if col % 11 == 5 && row % 7 == 3 {
                        'c'
                    } else if in_room && (col + row) % 9 == 0 {
                        'x'
                    } else {
                        '.'
                    }
                })
                .collect()
        })
        .collect()
}

/// The scene text: the camera with its rig, the tilemap and the unit.
pub fn scene() -> String {
    let [width, height] = MAP;
    let rows: String = map_rows()
        .iter()
        .map(|row| format!("          - \"{row}\"\n"))
        .collect();
    let legend: String = [
        (".", "tiles/floor"),
        ("#", "tiles/wall"),
        ("c", "tiles/crate"),
        ("x", "tiles/hazard"),
    ]
    .iter()
    .map(|(glyph, frame)| {
        format!(
            "          \"{glyph}\":\n            atlas: sprites/gallery.atlas.yaml\n            frame: {frame}\n"
        )
    })
    .collect();
    let origin = [0.5 * CELL, height - 0.5 * CELL];
    format!(
        r#"format: 1
seed: 1
entities:
  - name: camera
    components:
      Transform: {{}}
      Camera:
        near: 1.0
        projection:
          type: orthographic
          height: {START_HEIGHT:?}
          pixel_snap: true
      CameraRig:
        rig:
          mode:
            pan_xy:
              view_height:
                start: {START_HEIGHT:?}
                min: 8.0
                max: 24.0
                # Whole pixel scales of the atlas. A scene without pixel art lists chosen
                # heights instead: `steps: {{ heights: [..] }}`, here in block style.
                steps:
                  pixels_per_unit: 16.0
              pan_speed: 0.75
              glide_half_life: 0.15
              limits:
                min:
                  - 0.0
                  - 0.0
                max:
                  - {width:?}
                  - {height:?}
                margin:
                  left: {PANEL:?}
  - name: map
    components:
      Transform:
        translation:
          - {origin_x:?}
          - {origin_y:?}
          - 0.0
      Tilemap:
        cell_size: {CELL:?}
        legend:
{legend}        rows:
{rows}  - name: unit
    components:
      Transform:
        translation:
          - {unit_x:?}
          - {unit_y:?}
          - 0.5
      Sprite:
        atlas: sprites/gallery.atlas.yaml
        frame: ship/idle
"#,
        origin_x = origin[0],
        origin_y = origin[1],
        unit_x = UNIT[0],
        unit_y = UNIT[1],
    )
}

// --- Headless demo `main` ------------------------------------------------------------------------

/// One tick of the script: the input events injected before it runs.
pub type Tick = Vec<InputEvent>;

pub const CENTRE: [f32; 2] = [960.0, 540.0];
pub const LEFT_EDGE: [f32; 2] = [0.0, 540.0];
pub const WHEEL_AT: [f32; 2] = [1300.0, 400.0];
pub const DRAG_TO: [f32; 2] = [1200.0, 650.0];

pub fn idle() -> Tick {
    Vec::new()
}

pub fn move_to(position: [f32; 2]) -> Tick {
    vec![InputEvent::MouseMove { position }]
}

pub fn wheel(notches: f32) -> Tick {
    vec![
        InputEvent::MouseMove { position: WHEEL_AT },
        InputEvent::MouseWheel {
            delta: [0.0, notches],
        },
    ]
}

pub fn key_down(key: Key) -> Tick {
    vec![InputEvent::KeyDown { key }]
}

pub fn key_up(key: Key) -> Tick {
    vec![InputEvent::KeyUp { key }]
}

/// A key pressed and released inside one tick: `was_pressed` sees it, `is_held` does not.
pub fn tap(key: Key) -> Tick {
    vec![InputEvent::KeyDown { key }, InputEvent::KeyUp { key }]
}

/// `ticks` entries under one label, `first` on the first and nothing on the rest.
fn run_of(
    label: &'static str,
    ticks: usize,
    first: Tick,
) -> impl Iterator<Item = (&'static str, Tick)> {
    (0..ticks).map(move |n| (label, if n == 0 { first.clone() } else { idle() }))
}

/// The scripted run, each phase under one label.
pub fn script() -> Vec<(&'static str, Tick)> {
    let mut script: Vec<(&'static str, Tick)> = Vec::new();
    // No mouse event yet: the cursor has never been seen, so the edge does not pan.
    script.extend(run_of("idle, no mouse yet", 5, idle()));
    script.push(("cursor to the centre", move_to(CENTRE)));
    script.extend(run_of("hold D", 20, key_down(Key::D)));
    script.push(("release D", key_up(Key::D)));
    for _ in 0..3 {
        script.push(("wheel in", wheel(1.0)));
    }
    for _ in 0..2 {
        script.push(("wheel out", wheel(-1.0)));
    }
    script.push((
        "press right",
        vec![
            InputEvent::MouseMove { position: CENTRE },
            InputEvent::MouseDown {
                button: MouseButton::Right,
            },
        ],
    ));
    for step in 1..=5 {
        let t = step as f32 / 5.0;
        script.push((
            "drag",
            move_to([
                CENTRE[0] + (DRAG_TO[0] - CENTRE[0]) * t,
                CENTRE[1] + (DRAG_TO[1] - CENTRE[1]) * t,
            ]),
        ));
    }
    script.push((
        "release right",
        vec![InputEvent::MouseUp {
            button: MouseButton::Right,
        }],
    ));
    script.extend(run_of("left edge", 20, move_to(LEFT_EDGE)));
    script.push(("back to the centre", move_to(CENTRE)));
    script.push(("press R", tap(Key::R)));
    script.extend(run_of("show the room", 90, idle()));
    script.push(("press M", tap(Key::M)));
    script.extend(run_of("whole map", 5, idle()));
    script.push(("press R again", tap(Key::R)));
    script.extend(run_of("glide to the room", 5, idle()));
    script.extend(run_of("A stops the glide", 5, key_down(Key::A)));
    script.push(("release A", key_up(Key::A)));
    script.extend(run_of("at rest", 10, idle()));
    script.push(("press G", tap(Key::G)));
    script.extend(run_of("glide to the unit", 90, idle()));
    script
}

/// What one tick left behind.
#[derive(Clone, Debug, PartialEq)]
pub struct Sample {
    pub label: &'static str,
    pub focus: [f32; 2],
    /// The `Camera`'s visible height, which the rig writes.
    pub height: f32,
    /// The whole pixel scale at rest; `None` while a show glides.
    pub scale: Option<u32>,
    pub gliding: bool,
    pub hash: u64,
}

/// Builds the game at `extent` and runs `script`, one tick per entry, injecting events through
/// `input.inject` — the route the window and the editor use.
pub fn run(extent: (u32, u32), script: &[(&'static str, Tick)]) -> Result<Vec<Sample>, String> {
    let mut engine = game().build().map_err(|d| d.to_string())?;
    engine.set_render_size(extent.0, extent.1);
    engine
        .load_inline_scene(&scene())
        .map_err(|ds| format!("{ds:?}"))?;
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
        let hash = engine.world_hash().map_err(|d| d.to_string())?.as_u64();
        let world = engine.world();
        let id = world
            .entities()
            .find(|&id| world.has::<CameraRig>(id))
            .ok_or("the camera rig is gone")?;
        let (Ok(Some(rig)), Ok(Some(camera))) =
            (world.get::<CameraRig>(id), world.get::<Camera>(id))
        else {
            return Err("the camera is gone".into());
        };
        let Projection::Orthographic { height, .. } = camera.projection else {
            return Err("the camera is not orthographic".into());
        };
        samples.push(Sample {
            label,
            focus: rig.state.pan_focus.unwrap_or([0.0, 0.0]),
            height,
            scale: rig.state.pan_scale,
            gliding: rig.state.pan_glide.is_some(),
            hash,
        });
    }
    Ok(samples)
}

fn main() -> ExitCode {
    let samples = match run((1920, 1080), &script()) {
        Ok(samples) => samples,
        Err(error) => {
            eprintln!("{error}");
            return ExitCode::FAILURE;
        }
    };
    for (tick, s) in samples.iter().enumerate() {
        let scale = s.scale.map_or_else(|| "-".to_string(), |k| k.to_string());
        println!(
            "tick {tick:3}: {:<22} focus [{:6.2}, {:6.2}]  height {:5.2}  scale {scale}  gliding {}",
            s.label, s.focus[0], s.focus[1], s.height, s.gliding
        );
    }
    ExitCode::SUCCESS
}
