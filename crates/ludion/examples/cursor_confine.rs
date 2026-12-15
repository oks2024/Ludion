//! **Cursor presence and confine** — a view that scrolls while the pointer rests at a window edge
//! keeps the pointer inside with [`CursorLock`] and stops when the pointer is away
//! (`ludion docs input`, "Confining the cursor").
//!
//! The confine is a host request, not sim state: headless and in the out-of-process viewer nothing
//! is listening. Where the pointer is *does* reach the sim, as the recorded `cursor_inside` event,
//! so `input.mouse().inside()` replays.
//!
//! The headless `main` starts confined, wires its own receiver in place of the window host, moves
//! the pointer to the right edge, takes it out of the window and brings it back, then presses `C`
//! and `Escape`. It prints the scroll direction after each pointer step and the request after each
//! key. A real game's `main` is `ludion::run(game())`.
//!
//! ```text
//! cargo run -p ludion --example cursor_confine
//! ```

use ludion::prelude::*;
use serde_json::{Value, json};
use std::process::ExitCode;

// --- The game (copyable) -------------------------------------------------------------------------

/// How close to an edge the pointer scrolls, in render-target pixels.
const EDGE: f32 = 16.0;

/// `[x, y]`, each `-1`, `0` or `1`; `+y` is down, like the pointer. A resource: it is derived from
/// sim state, so it is not hashed.
#[derive(Clone, Copy)]
struct Scroll([i8; 2]);

/// Scrolls towards the edge the pointer rests at, and not at all while it is outside the window.
fn edge_scroll(world: &mut World, _ctx: &SystemCtx) {
    let (Some(input), Some(extent)) = (
        world.resource::<InputState>(),
        world.resource::<RenderExtent>(),
    ) else {
        return;
    };
    let (mouse, (width, height)) = (input.mouse(), extent.size());
    let toward = |at: f32, size: u32| i8::from(at >= size as f32 - EDGE) - i8::from(at < EDGE);
    let [x, y] = mouse.position();
    let scroll = if mouse.inside() {
        [toward(x, width), toward(y, height)]
    } else {
        [0, 0]
    };
    world.insert_resource(Scroll(scroll));
}

/// `C` confines the pointer, `Escape` frees it.
fn confine_keys(world: &mut World, _ctx: &SystemCtx) {
    let Some(input) = world.resource::<InputState>() else {
        return;
    };
    let (confine, release) = (input.was_pressed(Key::C), input.was_pressed(Key::Escape));
    if let Some(lock) = world.resource_mut::<CursorLock>() {
        if confine {
            lock.confine();
        }
        if release {
            lock.release();
        }
    }
}

/// The game: confined from the start, two systems. A real game's `main` is just
/// `ludion::run(game())`.
pub fn game() -> EngineBuilder {
    Engine::builder()
        .cursor(CursorMode::Confined)
        .system("edge_scroll", edge_scroll)
        .system("confine_keys", confine_keys)
}

// --- Headless demo `main` ------------------------------------------------------------------------

fn main() -> ExitCode {
    match demo() {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("{message}");
            ExitCode::FAILURE
        }
    }
}

fn demo() -> Result<(), String> {
    let mut engine = game()
        .build()
        .map_err(|diagnostic| diagnostic.to_string())?;
    let (tx, rx) = crossbeam_channel::unbounded();
    engine.set_cursor_lock_sender(tx);

    // The right edge of the default 1280x720 target, half way down.
    let right_edge = [1275.0_f32.to_bits(), 360.0_f32.to_bits()];
    let pointer_steps = [
        (
            "at the right edge",
            json!({ "kind": "mouse_move", "position_bits": right_edge }),
            [1, 0],
        ),
        (
            "outside the window",
            json!({ "kind": "cursor_inside", "inside": false }),
            [0, 0],
        ),
        (
            "back inside",
            json!({ "kind": "cursor_inside", "inside": true }),
            [1, 0],
        ),
    ];
    for (label, event, expected) in pointer_steps {
        tick(&mut engine, event)?;
        let Scroll(scroll) = *engine
            .world()
            .resource::<Scroll>()
            .ok_or("the scroll resource is missing")?;
        println!("{label}: scroll {scroll:?}");
        if scroll != expected {
            return Err(format!("expected scroll {expected:?}"));
        }
    }

    for (key, expected) in [
        (Key::C, CursorGrab::Confined),
        (Key::Escape, CursorGrab::Released),
    ] {
        tick(&mut engine, json!({ "kind": "key_down", "key": key }))?;
        let request = rx.try_recv().map_err(|_| "no cursor request arrived")?;
        println!("{key:?}: the window host would receive {request:?}");
        if request != expected {
            return Err(format!("expected {expected:?}"));
        }
    }
    Ok(())
}

/// Injects the event and advances one tick.
fn tick(engine: &mut Engine, event: Value) -> Result<(), String> {
    engine
        .execute(Command::InputInject(command::InputInjectParams {
            frame: None,
            event,
        }))
        .map_err(|diagnostic| diagnostic.to_string())?;
    engine.advance_live();
    Ok(())
}
