//! A top-down view over a ground plane: arrow keys or WASD, the cursor at the window's edge, a right
//! drag, the wheel toward the cursor, a glide that brings a point into the clear part of the view,
//! and `H` cutting home.
//!
//! The camera carries a `CameraRig` in `pan` mode. Nothing here moves it by hand: the `camera_input`
//! system writes this tick's intents (`add_pan`, `drag_pan`, `add_zoom`, `glide_pan`, `place_pan`) and the rig owns
//! the math, so the headless run below is the same code a real game's `main` hosts with
//! `ludion::run(game())`. `edge_pan_stick` and `wheel_zoom_pan` turn the cursor and the wheel into
//! those intents; the edge stick is zero until the cursor has moved, so the opening ticks are still.
//! `T` adds trauma, which the cut home keeps.
//!
//! The headless `main` drives a scripted run over the engine's real input route and prints the
//! focus, distance and glide state after each step.
//!
//! ```text
//! cargo run -p ludion --example pan_camera
//! ```

use ludion::prelude::*;
use std::process::ExitCode;

// --- The game (copyable) -------------------------------------------------------------------------

/// The cursor-to-edge margin that pans, in canvas units (the UI's 1080-tall reference canvas).
pub const EDGE_MARGIN: f32 = 24.0;
/// The ground point `G` brings into view, `[x, z]`.
pub const POINT: [f32; 2] = [30.0, -25.0];
/// Where in the view it must end up: right of a left panel, clear of the top and bottom.
pub const SAFE: ViewRect = ViewRect {
    min: [0.25, 0.1],
    max: [1.0, 0.9],
};
/// Where `H` cuts the view to, `[x, z]`.
pub const HOME: [f32; 2] = [-10.0, 10.0];
/// The distance `H` cuts the view to.
pub const HOME_DISTANCE: f32 = 30.0;

pub fn game() -> EngineBuilder {
    Engine::builder().system("camera_input", camera_input)
}

/// Writes this tick's pan intents on the rig: keys plus the screen edge, a right drag, the wheel,
/// a glide on `G`, a cut home on `H` and a jolt of trauma on `T`.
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
    let axis = |plus: Key, minus: Key| {
        f32::from(u8::from(input.is_held(plus))) - f32::from(u8::from(input.is_held(minus)))
    };
    let edge = edge_pan_stick(&input, extent, EDGE_MARGIN);
    let right = axis(Key::D, Key::A) + axis(Key::Right, Key::Left) + edge[0];
    let forward = axis(Key::W, Key::S) + axis(Key::Up, Key::Down) + edge[1];
    add_pan(rig, right, forward);
    let mouse = input.mouse();
    if mouse.is_held(MouseButton::Right) && mouse.position_seen() {
        drag_pan(rig, mouse.position());
    }
    // A game with UI passes `ui_pointer_step`'s `wheel_consumed` here, so a wheel over a list does
    // not also zoom the view.
    wheel_zoom_pan(rig, &input, false);
    if input.was_pressed(Key::G) {
        glide_pan(rig, POINT, SAFE);
    }
    if input.was_pressed(Key::H) {
        place_pan(rig, HOME, Some(HOME_DISTANCE));
    }
    if input.was_pressed(Key::T) {
        add_trauma(rig, 0.5);
    }
}

// --- Headless demo `main` ------------------------------------------------------------------------

pub const SCENE: &str = r#"format: 1
seed: 1
entities:
  - name: camera
    components:
      Transform: {}
      Camera:
        projection:
          type: perspective
          fov_y_deg: 60.0
      CameraRig:
        rig:
          mode:
            pan:
              pitch_deg: 55.0
              distance: 20.0
              distance_min: 5.0
              distance_max: 60.0
              pan_speed: 0.75
              zoom_step: 0.1
              glide_half_life: 0.25
              bounds:
                min:
                  - -40.0
                  - -40.0
                max:
                  - 40.0
                  - 40.0
"#;

/// One tick of the script: the input events injected before it runs.
pub type Tick = Vec<InputEvent>;

pub const CENTRE: [f32; 2] = [960.0, 540.0];
pub const LEFT_EDGE: [f32; 2] = [0.0, 540.0];
pub const WHEEL_AT: [f32; 2] = [1400.0, 300.0];
pub const DRAG_TO: [f32; 2] = [700.0, 700.0];

pub fn idle() -> Tick {
    Vec::new()
}

pub fn move_to(position: [f32; 2]) -> Tick {
    vec![InputEvent::MouseMove { position }]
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
    script.extend(run_of("left edge", 20, move_to(LEFT_EDGE)));
    script.extend(run_of(
        "cursor outside",
        10,
        vec![InputEvent::CursorInside { inside: false }],
    ));
    script.push((
        "back inside at the centre",
        vec![
            InputEvent::CursorInside { inside: true },
            InputEvent::MouseMove { position: CENTRE },
        ],
    ));
    script.extend(run_of(
        "unfocused at the edge",
        10,
        vec![
            InputEvent::MouseMove {
                position: LEFT_EDGE,
            },
            InputEvent::Focus { gained: false },
        ],
    ));
    script.push((
        "focus back at the centre",
        vec![
            InputEvent::Focus { gained: true },
            InputEvent::MouseMove { position: CENTRE },
        ],
    ));
    script.push((
        "wheel in 3",
        vec![
            InputEvent::MouseMove { position: WHEEL_AT },
            InputEvent::MouseWheel { delta: [0.0, 3.0] },
        ],
    ));
    script.push((
        "wheel out 1",
        vec![InputEvent::MouseWheel { delta: [0.0, -1.0] }],
    ));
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
    script.push(("press G", tap(Key::G)));
    script.extend(run_of("glide", 120, idle()));
    script.push(("press H", tap(Key::H)));
    script.extend(run_of("home", 5, idle()));
    script.push(("press T", tap(Key::T)));
    script.push(("press G again", tap(Key::G)));
    script.extend(run_of("glide again", 10, idle()));
    script.push(("press H mid-glide", tap(Key::H)));
    script.extend(run_of("after home", 10, idle()));
    script.extend(run_of("hold D past the bound", 300, key_down(Key::D)));
    script
}

/// What one tick left behind.
#[derive(Clone, Debug, PartialEq)]
pub struct Sample {
    pub label: &'static str,
    pub focus: [f32; 2],
    pub distance: f32,
    pub gliding: bool,
    pub trauma: f32,
    pub hash: u64,
}

/// Builds the game and runs `script`, one tick per entry, injecting events through `input.inject`
/// — the route the window and the editor use.
pub fn run(script: &[(&'static str, Tick)]) -> Result<Vec<Sample>, String> {
    let mut engine = game().build().map_err(|d| d.to_string())?;
    engine.set_render_size(1920, 1080);
    engine
        .load_inline_scene(SCENE)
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
        let rig = world
            .entities()
            .find(|&id| world.has::<CameraRig>(id))
            .and_then(|id| world.get::<CameraRig>(id).ok().flatten())
            .ok_or("the camera rig is gone")?;
        samples.push(Sample {
            label,
            focus: rig.state.pan_focus.unwrap_or([0.0, 0.0]),
            distance: rig.state.pan_distance.unwrap_or(0.0),
            gliding: rig.state.pan_glide.is_some(),
            trauma: rig.trauma,
            hash,
        });
    }
    Ok(samples)
}

fn main() -> ExitCode {
    let samples = match run(&script()) {
        Ok(samples) => samples,
        Err(error) => {
            eprintln!("{error}");
            return ExitCode::FAILURE;
        }
    };
    for (tick, s) in samples.iter().enumerate() {
        println!(
            "tick {tick:3}: {:<26} focus [{:7.2}, {:7.2}]  distance {:6.2}  gliding {:<5}  trauma {:4.2}",
            s.label, s.focus[0], s.focus[1], s.distance, s.gliding, s.trauma
        );
    }
    ExitCode::SUCCESS
}
