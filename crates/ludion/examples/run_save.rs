//! A **suspended run**: save the running game at a "room boundary" or when the player closes it,
//! and resume it in a later process.
//!
//! Closing the window or Ctrl-C gives the game one last tick, in which [`Shutdown::closing`] is true;
//! [`Engine::closing_tick`] runs it here.
//!
//! A game system calls [`RunSave::suspend`]; a live host (one that enabled persistence) writes
//! `save/suspend.json` at the frame boundary. The next boot reads it back as [`RunSave::pending`], and
//! `resume()` restores the world in place. A run of another game build loads when nothing in it is
//! lost; otherwise, as for another engine version, it is refused with `L1401`.
//!
//! Everything above the `main` divider is copyable. Run it headless (writes only under a temp dir):
//!
//! ```text
//! cargo run -p ludion --example run_save
//! ```

use ludion::prelude::*;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

// --- The game (copyable) -------------------------------------------------------------------------

/// Progress through the run; it changes every tick, so a wrong resume would show in the hash.
#[derive(Serialize, Deserialize, JsonSchema, Default, Clone, Debug)]
#[serde(default)]
struct Progress {
    steps: u32,
    /// A run is being played; false on the title screen.
    playing: bool,
}

/// The "room boundary" frame at which the game suspends.
const BOUNDARY: u64 = 4;

fn advance(world: &mut World, ctx: &SystemCtx) {
    let mut playing = false;
    let entities: Vec<EntityId> = world.entities().collect();
    for entity in entities {
        if let Some(progress) = world.get_mut::<Progress>(entity).unwrap()
            && progress.playing
        {
            progress.steps += 1;
            playing = true;
        }
    }
    let closing = world.resource::<Shutdown>().is_some_and(Shutdown::closing);
    // Only during a run: from the title, this would replace the player's suspended one.
    if playing
        && (closing || ctx.frame.as_u64() == BOUNDARY)
        && let Some(run) = world.resource_mut::<RunSave>()
    {
        run.suspend();
    }
}

pub fn game() -> EngineBuilder {
    Engine::builder()
        .components(|reg| reg.register::<Progress>("Progress"))
        .run_save()
        .system("advance", advance)
}

const PLAYING: &str = concat!(
    "format: 1\n",
    "seed: 7\n",
    "entities:\n",
    "  - name: hero\n",
    "    components:\n",
    "      Progress:\n",
    "        playing: true\n",
);

const TITLE: &str = concat!(
    "format: 1\n",
    "seed: 7\n",
    "entities:\n",
    "  - name: hero\n",
    "    components:\n",
    "      Progress: {}\n",
);

/// The suspended run a title screen offers to resume: not one the boot read refused.
fn offered(run: &RunSave) -> Option<&SuspendInfo> {
    run.pending().filter(|info| info.refusal.is_none())
}

// --- Headless demo `main` ------------------------------------------------------------------------

fn steps(engine: &Engine) -> u32 {
    let world = engine.world();
    world
        .entities()
        .find_map(|entity| world.get::<Progress>(entity).unwrap())
        .map(|progress| progress.steps)
        .expect("the scene has a Progress entity")
}

/// A new process of the game on `root`, showing `scene`.
fn boot(root: &Path, scene: &str) -> Engine {
    let mut engine = game().project_root(root).persist_profile().build().unwrap();
    engine.load_inline_scene(scene).unwrap();
    engine.advance_live();
    engine
}

fn main() -> ExitCode {
    let root: PathBuf =
        std::env::temp_dir().join(format!("ludion-run-save-example-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let file = root.join("save/suspend.json");

    // Run 1: play past the boundary, then the player closes the game.
    let (suspended_hash, saved_on_close) = {
        let mut engine = boot(&root, PLAYING);
        for _ in 0..BOUNDARY + 2 {
            engine.advance_live();
        }
        let closed = engine.closing_tick();
        println!(
            "run 1: closed at frame {}, steps {}",
            engine.frame().as_u64(),
            steps(&engine)
        );
        (engine.world_hash().unwrap(), closed && file.exists())
    };

    // Run 2: the player looks at the title screen and closes the game: the run stays as it was.
    let kept = {
        let before = std::fs::read(&file).ok();
        let closed = boot(&root, TITLE).closing_tick();
        let same = closed && before.is_some() && std::fs::read(&file).ok() == before;
        println!("run 2: closed on the title, the suspended run is unchanged: {same}");
        same
    };

    // Run 3: resume it.
    let mut engine = boot(&root, TITLE);
    let info = offered(engine.world().resource::<RunSave>().unwrap())
        .cloned()
        .expect("run 1 left a suspended run");
    println!("run 3: pending run from frame {}", info.frame.as_u64());
    engine
        .world_mut()
        .resource_mut::<RunSave>()
        .unwrap()
        .resume();
    engine.advance_live();
    let outcome = engine
        .world()
        .resource::<RunSave>()
        .unwrap()
        .last_resume()
        .cloned();
    println!("run 3: {outcome:?}; frame {}", engine.frame().as_u64());
    let resumed = matches!(outcome, Some(ResumeOutcome::Resumed { .. }));
    let same_world = engine.world_hash().unwrap() == suspended_hash;
    let file_gone = !file.exists();
    println!("run 3: world hash matches the closed world: {same_world}");
    println!("run 3: suspend.json is gone: {file_gone}");

    let _ = std::fs::remove_dir_all(&root);
    if saved_on_close && kept && resumed && same_world && file_gone {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}
