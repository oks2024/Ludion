//! A game's own diagnostic codes — rules over its data-docs, raised as `L9xxx`.
//!
//! A game registers each code once with [`EngineBuilder::diagnostic`] (`L9000`–`L9999`, a severity,
//! explain text whose first line is the title) and then uses it like an engine code. Here a
//! [`validate_docs`](EngineBuilder::validate_docs) pass checks the shape of a `kind: mission` map:
//! the `L9001` error refuses the boot (and fails `--check-docs`), the `L9002` warning prints and
//! lets it start. A game binary explains them with `cargo run -p <game> -- --explain L9001`.
//!
//! Everything above the `main` divider is copyable into a real game as-is.
//!
//! Run it headless (boots on a ragged mission and prints the refusal):
//!
//! ```text
//! cargo run -p ludion --example game_codes
//! ```

use ludion::prelude::*;
use std::process::ExitCode;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

// --- The game (copyable) -------------------------------------------------------------------------

/// A mission's map, authored as a `kind: mission` data-doc: one string per row of cells.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug)]
struct MissionDoc {
    rows: Vec<String>,
}

const RAGGED_ROW: DiagnosticCode = DiagnosticCode::new("L9001");
const EMPTY_MAP: DiagnosticCode = DiagnosticCode::new("L9002");

/// Every mission whose map breaks a rule, each at the document path of the field that broke it.
fn check_missions(world: &World) -> Vec<Diagnostic> {
    let Some(missions) = world.resource::<DocStore<MissionDoc>>() else {
        return Vec::new();
    };
    let mut found = Vec::new();
    for (name, mission) in missions.iter() {
        let Some(first) = mission.rows.first() else {
            found.push(
                Diagnostic::new(EMPTY_MAP, format!("mission `{name}` has no map rows"))
                    .with_path(format!("mission/{name}/rows")),
            );
            continue;
        };
        let width = first.chars().count();
        for (i, row) in mission.rows.iter().enumerate() {
            let len = row.chars().count();
            if len != width {
                found.push(
                    Diagnostic::new(
                        RAGGED_ROW,
                        format!("mission `{name}` row {i} is {len} wide, row 0 is {width}"),
                    )
                    .with_path(format!("mission/{name}/rows/{i}"))
                    .with_help("pad or trim the row to row 0's length"),
                );
            }
        }
    }
    found
}

/// The game: its two codes, the `mission` doc kind, and the pass that raises them.
pub fn game() -> EngineBuilder {
    Engine::builder()
        .diagnostic(
            RAGGED_ROW,
            Severity::Error,
            "A mission map row's length differs from row 0's.",
        )
        .diagnostic(EMPTY_MAP, Severity::Warning, "A mission map has no rows.")
        .doc_kind::<MissionDoc>("mission")
        .validate_docs(check_missions)
}

// --- Headless demo `main` ------------------------------------------------------------------------

/// A mission whose second row is one cell short.
const RAGGED: &str = "format: 1\nkind: mission\nrows:\n  - \"####\"\n  - \"#.#\"\n";

/// Boots on the ragged mission and prints the refusal. An empty scratch root keeps the doc text the
/// only content.
fn main() -> ExitCode {
    let root = std::env::temp_dir().join(format!("ludion-game-codes-{}", std::process::id()));
    if let Err(error) = std::fs::create_dir_all(&root) {
        eprintln!("could not create the demo content root: {error}");
        return ExitCode::FAILURE;
    }
    let built = game()
        .project_root(&root)
        .doc_text("missions/ragged.yaml", RAGGED)
        .build();
    match built {
        Err(refusal) => {
            println!("{refusal}");
            ExitCode::SUCCESS
        }
        Ok(_) => {
            eprintln!("the ragged mission was accepted");
            ExitCode::FAILURE
        }
    }
}
