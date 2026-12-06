//! Saved presses: an input buffer kept in the game, not the engine. A press made a little too early —
//! while the current move is still running — is remembered and acts when the move allows it.
//!
//! Two systems share one hashed `SavedPresses` component. `save_presses` runs every tick and appends
//! each `Actions::pressed` edge with the game frame it was made on; `consume_presses` returns on
//! `!ctx.game_advanced()`, so it acts only on advanced gameplay frames: it drops entries older than `buffer_frames`, and starts the oldest saved
//! press once the move lock (`busy_until`) is over. The window counts on the game clock, so a pause
//! or a slow-motion stretch holds a saved press instead of expiring it (`ludion docs game-clock`).
//! `buffer_frames` lives in the scene file, not in Rust.
//!
//! Everything above the `main` divider is copyable into a real game. Run it headless (scripts the
//! situations and prints the moves each one performs):
//!
//! ```text
//! cargo run -p ludion --example input_buffer
//! ```

use ludion::prelude::*;
use std::process::ExitCode;
use std::sync::atomic::{AtomicU32, Ordering};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

// --- The game (copyable) -------------------------------------------------------------------------

const ATTACK: ActionName = ActionName::new("attack");
const DODGE: ActionName = ActionName::new("dodge");

/// Move codes stored in the hashed state, with the game frames each one locks the character for.
const ATTACK_CODE: u32 = 1;
const DODGE_CODE: u32 = 2;
const ATTACK_FRAMES: u64 = 10;
const DODGE_FRAMES: u64 = 6;

/// One saved press: which move, and the game frame it was made on.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, PartialEq, Eq)]
pub struct Press {
    pub action: u32,
    pub frame: u64,
}

/// The buffer. `pending` is in press order (oldest first); a `Vec` keeps the hash deterministic and
/// it is part of the world, so a snapshot restores it.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, Default)]
pub struct SavedPresses {
    /// How long a press waits, in game frames. A tunable: it is set in the scene file.
    pub buffer_frames: u64,
    /// The game frame the running move ends on; a new move may start at or after it.
    #[serde(default)]
    pub busy_until: u64,
    #[serde(default)]
    pub pending: Vec<Press>,
}

/// The moves that started, in order — what a game's animation or damage code would read.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, Default)]
pub struct Performed {
    #[serde(default)]
    pub log: Vec<Press>,
}

/// Demo only: holds or slows the game clock over a window of sim frames, to show the buffer ride it.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, Default)]
pub struct Pace {
    pub hold_from: u64,
    pub hold_to: u64,
    pub slow_from: u64,
    pub slow_to: u64,
}

/// Unguarded: a press made on a held tick is still saved.
fn save_presses(world: &mut World, ctx: &SystemCtx) {
    let Some(actions) = world.resource::<Actions>() else {
        return;
    };
    let mut made = Vec::new();
    if actions.pressed(ATTACK) {
        made.push(ATTACK_CODE);
    }
    if actions.pressed(DODGE) {
        made.push(DODGE_CODE);
    }
    let frame = ctx.game_frame.as_u64();
    for (saved,) in world.query::<(&mut SavedPresses,)>() {
        for &action in &made {
            saved.pending.push(Press { action, frame });
        }
    }
}

/// Guarded on gameplay time: expire, then start the oldest saved press if the move is over.
fn consume_presses(world: &mut World, ctx: &SystemCtx) {
    if !ctx.game_advanced() {
        return;
    }
    let now = ctx.game_frame.as_u64();
    for (saved, performed) in world.query::<(&mut SavedPresses, &mut Performed)>() {
        let window = saved.buffer_frames;
        saved
            .pending
            .retain(|p| now.saturating_sub(p.frame) <= window);
        if now >= saved.busy_until && !saved.pending.is_empty() {
            let press = saved.pending.remove(0);
            let frames = if press.action == ATTACK_CODE {
                ATTACK_FRAMES
            } else {
                DODGE_FRAMES
            };
            saved.busy_until = now + frames;
            performed.log.push(Press {
                action: press.action,
                frame: now,
            });
        }
    }
}

/// Demo only: the pause or slow-motion the scenarios script.
fn pace(world: &mut World, ctx: &SystemCtx) {
    let Some((p,)) = world.query::<(&Pace,)>().next().map(|(p,)| (*p,)) else {
        return;
    };
    let frame = ctx.frame.as_u64();
    let clock = world.resource_mut::<GameClock>().unwrap();
    if (p.hold_from..p.hold_to).contains(&frame) {
        clock.hold();
    } else if (p.slow_from..p.slow_to).contains(&frame) {
        clock.scale(0.1);
    }
}

/// The game: its components, its systems (registration order is run order), and the opt-in line.
pub fn game() -> EngineBuilder {
    Engine::builder()
        .components(|reg| {
            reg.register::<SavedPresses>("SavedPresses")?;
            reg.register::<Performed>("Performed")?;
            reg.register::<Pace>("Pace")
        })
        .system("pace", pace)
        .system("save_presses", save_presses)
        .system("consume_presses", consume_presses)
        .input_actions()
}

/// The committed action map (`input/actions.yaml` in a real game's content root).
const ACTIONS: &str = "\
format: 1
kind: input-actions
actions:
  attack:
    kind: button
    bindings:
      - key: J
  dodge:
    kind: button
    bindings:
      - key: K
";

// --- Headless demo `main` ------------------------------------------------------------------------

/// One scripted situation: when each key goes down, the buffer window, and an optional clock hold.
pub struct Scenario {
    pub name: &'static str,
    pub buffer_frames: u64,
    /// `(sim frame, key)`: a one-frame tap on the key.
    pub taps: &'static [(u64, &'static str)],
    pub pace: Pace,
}

const NO_PACE: Pace = Pace {
    hold_from: 0,
    hold_to: 0,
    slow_from: 0,
    slow_to: 0,
};

/// The four situations the docs recipe describes. Frame 2's attack locks the character until game
/// frame 12.
pub const SCENARIOS: [Scenario; 4] = [
    Scenario {
        name: "early press fires once when the move ends",
        buffer_frames: 6,
        taps: &[(2, "J"), (8, "J")],
        pace: NO_PACE,
    },
    Scenario {
        name: "a press older than the window expires",
        buffer_frames: 6,
        taps: &[(2, "J"), (4, "K")],
        pace: NO_PACE,
    },
    Scenario {
        name: "two saved presses fire in press order",
        buffer_frames: 12,
        taps: &[(2, "J"), (5, "K"), (7, "J")],
        pace: NO_PACE,
    },
    Scenario {
        name: "a held game clock keeps the press",
        buffer_frames: 6,
        taps: &[(2, "J"), (8, "K")],
        pace: Pace {
            hold_from: 9,
            hold_to: 40,
            slow_from: 0,
            slow_to: 0,
        },
    },
];

/// A press made while the clock is held, on a tick the guarded system skips.
pub const TAP_DURING_HOLD: Scenario = Scenario {
    name: "a press made during a hold is saved",
    buffer_frames: 6,
    taps: &[(2, "J"), (20, "K")],
    pace: Pace {
        hold_from: 9,
        hold_to: 40,
        slow_from: 0,
        slow_to: 0,
    },
};

/// The same press kept through a slow-motion stretch instead of a hold.
pub const SLOW_MOTION: Scenario = Scenario {
    name: "slow motion keeps the press",
    buffer_frames: 6,
    taps: &[(2, "J"), (8, "K")],
    pace: Pace {
        hold_from: 0,
        hold_to: 0,
        slow_from: 9,
        slow_to: 40,
    },
};

/// Runs one scenario headless and returns the moves it performed, as `(action, game frame)`.
pub fn run(scenario: &Scenario) -> Result<Vec<Press>, String> {
    static RUNS: AtomicU32 = AtomicU32::new(0);
    let root = std::env::temp_dir().join(format!(
        "ludion-input-buffer-example-{}-{}",
        std::process::id(),
        RUNS.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("input")).map_err(|e| e.to_string())?;
    std::fs::write(root.join("input").join("actions.yaml"), ACTIONS).map_err(|e| e.to_string())?;

    let mut engine = game()
        .project_root(&root)
        .build()
        .map_err(|d| d.to_string())?;
    let p = scenario.pace;
    let scene = format!(
        "format: 1\nentities:\n  - name: hero\n    components:\n      SavedPresses:\n        \
         buffer_frames: {}\n      Performed: {{}}\n      Pace:\n        hold_from: {}\n        \
         hold_to: {}\n        slow_from: {}\n        slow_to: {}\n",
        scenario.buffer_frames, p.hold_from, p.hold_to, p.slow_from, p.slow_to
    );
    engine.load_inline_scene(&scene).map_err(|ds| {
        ds.iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("\n")
    })?;

    for &(frame, key) in scenario.taps {
        for (at, kind) in [(frame, "key_down"), (frame + 1, "key_up")] {
            let params = command::InputInjectParams {
                frame: Some(FrameIndex::new(at)),
                event: serde_json::json!({ "kind": kind, "key": key }),
            };
            engine
                .execute(Command::InputInject(params))
                .map_err(|d| d.to_string())?;
        }
    }
    for _ in 0..60 {
        engine.advance_live();
    }

    let world = engine.world();
    let log = world
        .single::<Performed>()
        .and_then(|hero| world.get::<Performed>(hero).unwrap())
        .map_or_else(Vec::new, |p| p.log.clone());
    let _ = std::fs::remove_dir_all(&root);
    Ok(log)
}

fn main() -> ExitCode {
    for scenario in SCENARIOS.iter().chain([&TAP_DURING_HOLD, &SLOW_MOTION]) {
        match run(scenario) {
            Ok(log) => {
                println!("{}:", scenario.name);
                for press in log {
                    let name = if press.action == ATTACK_CODE {
                        "attack"
                    } else {
                        "dodge"
                    };
                    println!("  game frame {:3}  {name}", press.frame);
                }
            }
            Err(error) => {
                eprintln!("{error}");
                return ExitCode::FAILURE;
            }
        }
    }
    ExitCode::SUCCESS
}
