//! The staged scene-base pair: the variant loads the base's setup plus its own props, and loads
//! the same as its flattened text.

use std::path::{Path, PathBuf};

use ludion_ecs::World;
use ludion_engine::{Engine, Name};
use ludion_protocol::Command;
use ludion_protocol::command::{SceneLoadParams, SimStepParams};
use ludion_sim::WorldHash;

fn staged() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/gallery/staged")
}

fn hashes(engine: &mut Engine) -> Vec<WorldHash> {
    (0..4)
        .map(|_| {
            engine
                .execute(Command::SimStep(SimStepParams {
                    ticks: 1,
                    hash: false,
                }))
                .unwrap();
            engine.world_hash().unwrap()
        })
        .collect()
}

fn count(world: &mut World, name: &str) -> usize {
    world
        .query_ids::<(&Name,)>()
        .filter(|(_, (n,))| n.0 == name)
        .count()
}

#[test]
fn the_variant_loads_the_base_setup_and_its_props() {
    let mut engine = Engine::builder().project_root(staged()).build().unwrap();
    engine
        .execute(Command::SceneLoad(SceneLoadParams {
            path: "scene-base-variant.yaml".to_owned(),
        }))
        .unwrap();
    for name in ["camera", "sun", "sky", "ground", "crate", "ball"] {
        assert_eq!(count(engine.world_mut(), name), 1, "{name}");
    }
    assert_eq!(engine.world().entity_count(), 6);
    assert_eq!(engine.seed(), 11);

    let text = engine.scene_text().unwrap();
    assert!(!text.contains("base:"), "{text}");
    let based = hashes(&mut engine);
    let mut flat = Engine::builder().build().unwrap();
    flat.load_inline_scene(&text).unwrap();
    assert_eq!(based, hashes(&mut flat));
}
