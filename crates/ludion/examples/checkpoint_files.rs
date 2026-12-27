//! **Named checkpoint files**: keep several whole worlds on disk, list them as a load menu would,
//! and load one by name.
//!
//! A game system calls [`Checkpoints::persist_file`] and [`Checkpoints::load_file`]; the engine
//! drains them at the frame boundary. A host started with `persist_profile` writes
//! `save/checkpoints/<name>.json` under its save root. A file that would not load stays listed with
//! its [`RefusalKind`].
//!
//! Everything above the `main` divider is copyable. Run it headless:
//!
//! ```text
//! cargo run -p ludion --example checkpoint_files
//! ```

use ludion::prelude::*;
use std::path::Path;
use std::process::ExitCode;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

// --- The game (copyable) -------------------------------------------------------------------------

/// Progress through the run; it changes every tick, so a wrong load would show.
#[derive(Serialize, Deserialize, JsonSchema, Default, Clone, Debug)]
#[serde(default)]
struct Progress {
    steps: u32,
}

/// The frames at which the player saves twice, then asks for the first save back.
const FIRST_SAVE: u64 = 3;
const SECOND_SAVE: u64 = 7;
const LOAD: u64 = 11;

fn advance(world: &mut World, ctx: &SystemCtx) {
    let entities: Vec<EntityId> = world.entities().collect();
    for entity in entities {
        if let Some(progress) = world.get_mut::<Progress>(entity).unwrap() {
            progress.steps += 1;
        }
    }
    let Some(checkpoints) = world.resource_mut::<Checkpoints>() else {
        return;
    };
    match ctx.frame.as_u64() {
        FIRST_SAVE => checkpoints.persist_file("file-1", "First save"),
        SECOND_SAVE => checkpoints.persist_file("file-2", "Second save"),
        LOAD => checkpoints.load_file("file-1"),
        _ => {}
    }
}

pub fn game() -> EngineBuilder {
    Engine::builder()
        .components(|reg| reg.register::<Progress>("Progress"))
        .checkpoints(CheckpointConfig::default())
        .system("advance", advance)
}

/// One row of a load menu. The words for a refused file come from its kind.
fn menu_line(file: &CheckpointFileInfo) -> String {
    let summary = file
        .header
        .as_ref()
        .map_or("(unknown save)", |header| header.summary.as_str());
    let note = match file.refusal {
        None => "ready",
        // Another engine version, or a change this version would lose something of.
        Some(RefusalKind::OtherBuild) => "from another version of the game",
        Some(RefusalKind::Unreadable) => "damaged",
        Some(RefusalKind::MissingFiles) => "game files are missing",
        Some(_) => "cannot be loaded",
    };
    format!("{}: {summary} [{note}]", file.name)
}

const SCENE: &str = concat!(
    "format: 1\n",
    "seed: 7\n",
    "entities:\n",
    "  - name: counter\n",
    "    components:\n",
    "      Progress: {}\n",
);

// --- Headless demo `main` ------------------------------------------------------------------------

fn boot(save_root: &Path) -> Engine {
    let mut engine = game()
        .project_root(save_root)
        .persist_profile()
        .build()
        .unwrap();
    engine.load_inline_scene(SCENE).unwrap();
    engine
}

fn steps(engine: &Engine) -> u32 {
    let world = engine.world();
    world
        .entities()
        .find_map(|entity| world.get::<Progress>(entity).unwrap())
        .map(|progress| progress.steps)
        .expect("the scene has a Progress entity")
}

fn menu(engine: &Engine) -> Vec<String> {
    let checkpoints = engine.world().resource::<Checkpoints>().unwrap();
    checkpoints.files().iter().map(menu_line).collect()
}

fn main() -> ExitCode {
    let root = std::env::temp_dir().join(format!(
        "ludion-example-checkpoint-files-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();

    let mut engine = boot(&root);
    let mut saved = 0;
    for frame in 0..=LOAD {
        engine.advance_live();
        if frame == FIRST_SAVE {
            saved = steps(&engine);
        }
    }
    let loaded = steps(&engine);
    for line in menu(&engine) {
        println!("{line}");
    }
    println!("saved at steps {saved}, loaded back to steps {loaded}");

    // A spoiled file stays listed after a relaunch, with why it would not load.
    std::fs::write(root.join("save/checkpoints/file-2.json"), "not a save").unwrap();
    let relaunched = boot(&root);
    let rows = menu(&relaunched);
    for line in &rows {
        println!("{line}");
    }
    let _ = std::fs::remove_dir_all(&root);

    let listed = rows
        == [
            "file-1: First save [ready]",
            "file-2: (unknown save) [damaged]",
        ];
    if saved == loaded && listed {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}
