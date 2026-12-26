//! A bare host releases a `space: world` emitter's particles as the engine does. No case needs a GPU.

use std::path::{Path, PathBuf};

use ludion_protocol::Command;
use ludion_protocol::command::SimStepParams;
use ludion_renderer::{FrameSize, ParticleInstance};

use crate::emitter_history::EmitterHistory;
use crate::render::{extract_scene_file, scene_file_driver};
use crate::{DebugCategories, Engine, QualityParams, builtin_registry};

const SIZE: (u32, u32) = (64, 64);
const TICKS: u64 = 30;

const PATH: &str = "\
format: 1
kind: path
points:
  - - 0.0
    - 0.0
    - 0.0
  - - 40.0
    - 0.0
    - 0.0
";

/// A world emitter riding the path, with a camera.
fn moving() -> String {
    "\
format: 1
seed: 3
entities:
  - name: cam
    components:
      Transform:
        translation:
          - 0.0
          - 0.0
          - 10.0
      Camera: {}
  - name: e
    components:
      Transform: {}
      PathFollower:
        path: line.path.yaml
        speed: 20.0
      ParticleEmitter:
        space: world
        rate: 90.0
"
    .to_owned()
}

/// A scene file beside its path document, in a directory of its own.
fn scene_file(name: &str, scene: &str) -> PathBuf {
    let dir =
        std::env::temp_dir().join(format!("ludion-bare-emitter-{}-{name}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("line.path.yaml"), PATH).unwrap();
    let file = dir.join("scene.yaml");
    std::fs::write(&file, scene).unwrap();
    file
}

fn engine_particles(file: &Path) -> Vec<ParticleInstance> {
    let mut engine = Engine::builder()
        .render_size(SIZE.0, SIZE.1)
        .load_scene_file(file)
        .expect("loads");
    engine
        .execute(Command::SimStep(SimStepParams {
            ticks: TICKS,
            hash: false,
        }))
        .expect("steps");
    engine
        .extract_present_scene()
        .expect("extracts")
        .0
        .particles
}

#[test]
fn the_bare_host_releases_as_the_engine_does() {
    let file = scene_file("render", &moving());
    let (bare, _, _) = extract_scene_file(
        &builtin_registry(),
        &file,
        FrameSize::native(SIZE.0, SIZE.1),
        &[],
        TICKS,
        &QualityParams::FULL,
        &DebugCategories::None,
        None,
    )
    .expect("extracts");
    assert!(!bare.particles.is_empty());
    assert_eq!(bare.particles, engine_particles(&file));
}

#[test]
fn a_frame_strip_cell_releases_as_the_engine_does() {
    let file = scene_file("strip", &moving());
    let scene = ludion_scene::parse(&moving()).expect("parses");
    let root = file.parent().expect("a directory");
    let cell = crate::sweep::frame_scene(root, &builtin_registry(), &scene, TICKS, SIZE)
        .expect("extracts");
    assert!(!cell.particles.is_empty());
    assert_eq!(cell.particles, engine_particles(&file));
}

#[test]
fn a_bare_host_with_only_local_emitters_inserts_no_history() {
    let local = moving().replace("        space: world\n", "");
    let file = scene_file("local", &local);
    let (driver, _) = scene_file_driver(
        &builtin_registry(),
        &file,
        &[],
        TICKS,
        &DebugCategories::None,
    )
    .expect("ticks");
    assert!(driver.world().resource::<EmitterHistory>().is_none());
}

/// A world emitter under a camera whose rig cuts on its first tick.
const RIGGED: &str = "\
format: 1
seed: 3
entities:
  - name: cam
    components:
      Transform:
        translation:
          - 0.0
          - 4.0
          - 10.0
      Camera: {}
      CameraRig:
        target:
          index: 1
          generation: 0
        rig:
          mode:
            chase:
              distance: 8.0
  - name: hero
    components:
      Transform: {}
  - name: e
    components:
      Parent:
        index: 0
        generation: 0
      Transform:
        translation:
          - 0.0
          - 0.0
          - -5.0
      ParticleEmitter:
        space: world
        rate: 90.0
";

#[test]
fn the_bare_host_clears_last_ticks_cuts() {
    let file = scene_file("rigged", RIGGED);
    let (bare, _, _) = extract_scene_file(
        &builtin_registry(),
        &file,
        FrameSize::native(SIZE.0, SIZE.1),
        &[],
        TICKS,
        &QualityParams::FULL,
        &DebugCategories::None,
        None,
    )
    .expect("extracts");
    assert!(!bare.particles.is_empty());
    assert_eq!(bare.particles, engine_particles(&file));
}
