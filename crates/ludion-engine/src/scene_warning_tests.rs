//! A scene whose values only warn loads, switches and restarts, and says each warning once.

use std::path::Path;

use ludion_core::codes::code;
use ludion_core::diagnostics::Diagnostic;
use ludion_ecs::{SystemCtx, World};
use ludion_protocol::Command;
use ludion_protocol::command::{PrefabCreateParams, SceneLoadParams, SimStepParams};
use ludion_protocol::event::{Event, LogEvent, LogLevel};
use ludion_testkit::ScratchDir;
use serde_json::json;

use crate::{Engine, Name, SceneSwitch};

/// A `UiRect` entry that covers the canvas and authors a `size`, which is ignored (`L1316`).
fn warned_entry(name: &str) -> String {
    format!(
        "  - name: {name}\n    components:\n      UiRect:\n        size:\n          - 10.0\n          - 10.0\n        fill: true\n"
    )
}

fn warned_scene(count: usize) -> String {
    let entries: String = (0..count).map(|i| warned_entry(&format!("r{i}"))).collect();
    format!("format: 1\nentities:\n{entries}")
}

const BROKEN_ENTRY: &str = "  - components:\n      Transform:\n        yy: 1.0\n";

const PANEL_PREFAB: &str = "format: 1\nkind: prefab\nname: panel\nentities:\n  - name: face\n    components:\n      UiRect:\n        size:\n          - 10.0\n          - 10.0\n        fill: true\n";

fn project(name: &str, files: &[(&str, &str)]) -> ScratchDir {
    let dir = ScratchDir::new(&format!("scene-warnings-{name}"));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    for (file, text) in files {
        std::fs::write(Path::new(dir.path()).join(file), text).unwrap();
    }
    dir
}

fn load(engine: &mut Engine, path: &str) -> Result<(), Diagnostic> {
    engine
        .execute(Command::SceneLoad(SceneLoadParams { path: path.into() }))
        .map(|_| ())
}

fn step(engine: &mut Engine, ticks: u64) {
    engine
        .execute(Command::SimStep(SimStepParams { ticks, hash: false }))
        .unwrap();
}

/// The `L1316` lines logged since the last call.
fn warned(engine: &mut Engine) -> Vec<LogEvent> {
    engine
        .take_events()
        .into_iter()
        .filter_map(|event| match event {
            Event::Log(log) => Some(log),
            _ => None,
        })
        .filter(|log| {
            log.diagnostic
                .as_ref()
                .is_some_and(|d| d.code == code::UI_RECT_FILL_IGNORES_PLACEMENT)
        })
        .collect()
}

/// The reply is the error, with the warnings listed before it in the document riding along.
fn assert_refused_for_the_error(refused: &Diagnostic) {
    assert_eq!(refused.code, code::SCENE_COMPONENT_MISMATCH, "{refused:?}");
    assert!(refused.severity.is_error());
    assert!(
        refused
            .related
            .iter()
            .any(|d| d.code == code::UI_RECT_FILL_IGNORES_PLACEMENT),
        "{refused:?}"
    );
}

#[test]
fn a_warned_scene_loads_and_says_so_once_without_a_tick() {
    let dir = project(
        "once",
        &[
            ("hud.yaml", &warned_scene(1)),
            ("broken.yaml", &format!("{}{BROKEN_ENTRY}", warned_scene(1))),
        ],
    );
    let mut engine = Engine::with_project_root(dir.path());
    engine.execute(Command::SimPause).unwrap();
    load(&mut engine, "hud.yaml").unwrap();
    let lines = warned(&mut engine);
    assert_eq!(lines.len(), 1);
    assert_eq!(lines[0].level, LogLevel::Warn);
    let diagnostic = lines[0].diagnostic.as_ref().unwrap();
    assert_eq!(
        diagnostic.path.as_deref(),
        Some("/entities/0/components/UiRect/size")
    );
    assert!(
        diagnostic.message.starts_with("`hud.yaml`: entity `r0`: "),
        "{}",
        diagnostic.message
    );

    step(&mut engine, 10);
    assert!(warned(&mut engine).is_empty());

    load(&mut engine, "hud.yaml").unwrap();
    assert_eq!(warned(&mut engine).len(), 1);

    assert_refused_for_the_error(&load(&mut engine, "broken.yaml").unwrap_err());
    assert_eq!(engine.world().entity_count(), 1, "the running world stays");
    assert!(warned(&mut engine).is_empty());
}

#[test]
fn more_than_twenty_warnings_end_in_one_count_line_on_every_load() {
    let broken = format!("{}{BROKEN_ENTRY}", warned_scene(25));
    let dir = project(
        "cap",
        &[("many.yaml", &warned_scene(25)), ("broken.yaml", &broken)],
    );
    let mut engine = Engine::with_project_root(dir.path());
    for _ in 0..2 {
        load(&mut engine, "many.yaml").unwrap();
        let lines = warned(&mut engine);
        assert_eq!(lines.len(), 21);
        let last = &lines[20].diagnostic.as_ref().unwrap().message;
        assert!(last.contains("25 warnings"), "{last}");
        assert!(last.contains("ludion check-scene"), "{last}");
    }
    assert_refused_for_the_error(&load(&mut engine, "broken.yaml").unwrap_err());
}

#[test]
fn a_prefab_part_that_only_warns_loads_and_spawns() {
    let scene = "format: 1\nentities:\n  - name: hud\n    prefab: panel.prefab.yaml\n";
    let dir = project(
        "prefab",
        &[("panel.prefab.yaml", PANEL_PREFAB), ("level.yaml", scene)],
    );
    let mut engine = Engine::with_project_root(dir.path());
    load(&mut engine, "level.yaml").unwrap();
    assert_eq!(warned(&mut engine).len(), 1);
    let spawned = crate::prefab::spawn_prefab(
        engine.world_mut(),
        "panel.prefab.yaml",
        None,
        Some("second"),
        false,
    )
    .expect("spawns");
    assert_eq!(spawned.len(), 1);
}

#[test]
fn prefab_create_accepts_a_value_that_only_warns() {
    let dir = project("create", &[("empty.yaml", "format: 1\nentities: []\n")]);
    let mut engine = Engine::with_project_root(dir.path());
    load(&mut engine, "empty.yaml").unwrap();
    let rect: ludion_components::UiRect =
        serde_json::from_value(json!({"fill": true, "size": [10.0, 10.0]})).unwrap();
    let world = engine.world_mut();
    let entity = world.spawn();
    world.insert(entity, Name("face".into())).unwrap();
    world.insert(entity, rect).unwrap();
    engine
        .execute(Command::PrefabCreate(PrefabCreateParams {
            entities: vec![entity],
            path: "made.prefab.yaml".into(),
        }))
        .expect("a warning refuses nothing");
    assert!(Path::new(dir.path()).join("made.prefab.yaml").is_file());
}

fn switch_on_first_tick(world: &mut World, ctx: &SystemCtx) {
    if ctx.frame.as_u64() == 0
        && let Some(switch) = world.resource_mut::<SceneSwitch>()
    {
        switch.request("next.yaml".to_string(), "gate".to_string(), Vec::new());
    }
}

fn restart_on_second_tick(world: &mut World, ctx: &SystemCtx) {
    if ctx.frame.as_u64() == 1
        && let Some(switch) = world.resource_mut::<SceneSwitch>()
    {
        switch.restart(Vec::new());
    }
}

#[test]
fn a_switch_into_a_warned_scene_says_it_once_and_is_not_degraded() {
    let next = format!(
        "format: 1\nentities:\n  - name: gate\n    components:\n      Transform: {{}}\n{}",
        warned_entry("hud")
    );
    let dir = project(
        "switch",
        &[
            ("start.yaml", "format: 1\nentities: []\n"),
            ("next.yaml", &next),
        ],
    );
    let mut engine = Engine::builder()
        .project_root(dir.path())
        .system("switch", switch_on_first_tick)
        .build()
        .expect("boots");
    load(&mut engine, "start.yaml").unwrap();
    engine.take_events();
    for _ in 0..5 {
        engine.advance_live();
    }
    assert_eq!(warned(&mut engine).len(), 1);
    assert!(engine.last_transition_error().is_none());
}

#[test]
fn a_restart_says_the_warning_again_and_is_not_degraded() {
    let dir = project("restart", &[("hud.yaml", &warned_scene(1))]);
    let mut engine = Engine::builder()
        .project_root(dir.path())
        .system("restart", restart_on_second_tick)
        .build()
        .expect("boots");
    load(&mut engine, "hud.yaml").unwrap();
    assert_eq!(warned(&mut engine).len(), 1);
    for _ in 0..5 {
        engine.advance_live();
    }
    assert_eq!(warned(&mut engine).len(), 1);
    assert!(engine.last_transition_error().is_none());
}
