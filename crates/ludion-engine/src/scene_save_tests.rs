//! Every gallery scene's own save would load, so the refusal of one that would not never stands
//! between a user and an unedited scene. Nothing is written.

use std::path::{Path, PathBuf};

use ludion_protocol::Command;
use ludion_protocol::command::{SceneLoadParams, SimStepParams};

use crate::Engine;

/// The scene files under `examples/gallery` and its `staged` folder that a save may write.
fn gallery() -> Vec<PathBuf> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/gallery");
    let mut scenes = Vec::new();
    for dir in [root.clone(), root.join("staged")] {
        for entry in std::fs::read_dir(&dir).expect("the gallery is readable") {
            let path = entry.unwrap().path();
            if path.extension().is_none_or(|e| e != "yaml") {
                continue;
            }
            let text = std::fs::read_to_string(&path).unwrap();
            if ludion_scene::peek_kind(&text).is_some() {
                continue;
            }
            if ludion_scene::parse(&text).is_ok_and(|scene| scene.generated_from.is_none()) {
                scenes.push(path);
            }
        }
    }
    scenes.sort();
    scenes
}

fn boot(dir: &Path) -> Engine {
    Engine::builder()
        .project_root(dir)
        .cover(Default::default())
        .perception(Default::default())
        .dialogue(Default::default())
        .sequences()
        .components(crate::trail::register)
        .components(crate::surface_ribbon::register)
        .components(crate::ai_levels::register)
        .components(crate::formation::register)
        .components(crate::target_assist::register)
        .components(crate::attack_places::register)
        .build()
        .expect("boots")
}

/// Why the save of the loaded scene `name` would not load, if it would not.
fn unloadable(engine: &Engine, name: &str) -> Option<String> {
    let text = match engine.save_text(name) {
        Ok(text) => text,
        Err(d) => return Some(format!("save: {} {}", d.code, d.message)),
    };
    let faults = engine.would_load(&text, name).err()?.faults;
    let fault = faults.get(crate::commands::primary(&faults))?;
    Some(format!("load: {} {}", fault.code, fault.message))
}

/// Judges every fourth gallery scene from `first`, as loaded and after one tick.
fn every_fourth_save_would_load(first: usize) {
    let mut failures = Vec::new();
    for path in gallery().into_iter().skip(first).step_by(4) {
        let dir = path.parent().unwrap();
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        let mut engine = boot(dir);
        let load = Command::SceneLoad(SceneLoadParams { path: name.clone() });
        if let Err(d) = engine.execute(load) {
            failures.push(format!("{name}: does not load: {} {}", d.code, d.message));
            continue;
        }
        if let Some(why) = unloadable(&engine, &name) {
            failures.push(format!("{name}: {why}"));
        }
        let step = Command::SimStep(SimStepParams {
            ticks: 1,
            hash: false,
        });
        match engine.execute(step) {
            Ok(_) => {
                if let Some(why) = unloadable(&engine, &name) {
                    failures.push(format!("{name}, after a tick: {why}"));
                }
            }
            Err(d) => failures.push(format!("{name}: does not step: {} {}", d.code, d.message)),
        }
    }
    assert!(failures.is_empty(), "{failures:#?}");
}

#[test]
fn a_gallery_save_would_load_1() {
    every_fourth_save_would_load(0);
}

#[test]
fn a_gallery_save_would_load_2() {
    every_fourth_save_would_load(1);
}

#[test]
fn a_gallery_save_would_load_3() {
    every_fourth_save_would_load(2);
}

#[test]
fn a_gallery_save_would_load_4() {
    every_fourth_save_would_load(3);
}
