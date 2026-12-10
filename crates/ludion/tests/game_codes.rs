//! Behavioral proof for the copyable game-codes example (`crates/ludion/examples/game_codes.rs`):
//! a ragged mission refuses the boot under the game's own `L9001`, and a clean one builds.
//!
//! The test compiles the example itself, so it proves the code a game copies.

#[path = "../examples/game_codes.rs"]
#[allow(dead_code)]
mod example;

use ludion::prelude::*;
use std::path::PathBuf;

/// An empty scratch root, so `doc_text` is the only content.
fn empty_root(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "ludion-game-codes-test-{}-{name}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn build(name: &str, mission: &str) -> Result<Engine, Diagnostic> {
    example::game()
        .project_root(empty_root(name))
        .doc_text("missions/first.yaml", mission)
        .build()
}

#[test]
fn a_ragged_mission_refuses_the_boot_under_the_games_code() {
    let ragged = "format: 1\nkind: mission\nrows:\n  - \"####\"\n  - \"#.#\"\n";
    let refusal = build("ragged", ragged).err().expect("the boot is refused");
    assert_eq!(refusal.code, DiagnosticCode::new("L9001"));
    assert_eq!(refusal.severity, Severity::Error);
    assert_eq!(
        refusal.path.as_deref(),
        Some("mission/missions/first.yaml/rows/1")
    );
    assert!(refusal.related.is_empty(), "the code is registered");
}

#[test]
fn a_clean_mission_builds() {
    let clean = "format: 1\nkind: mission\nrows:\n  - \"####\"\n  - \"#..#\"\n";
    let engine = build("clean", clean).expect("a rectangular map builds");
    assert!(engine.doc_validation_warnings().is_empty());
}
