//! Knockback on a motor character (an external game's request 0015): a game system calls
//! [`push_character`] once at frame 0, then moves the character by a small downward displacement
//! every tick. The push carries it along +x; the wall ahead removes the push's inward part, so the
//! printed push goes to zero and the feet stop short of the wall.
//!
//! The fixture is an inline scene with a `physics:` block, so no project files are needed.
//!
//! ```text
//! cargo run -p ludion-engine --example motor_push
//! ```

use std::path::PathBuf;
use std::process::ExitCode;

use ludion_ecs::{SystemCtx, World};
use ludion_engine::{Engine, Transform, move_character, push_character};
use ludion_physics::{CharacterMotor, CharacterMotorState};

/// The game's own system: one knockback at frame 0, then the per-tick move the moveset would make
/// (here only gravity), and a line every ten ticks.
fn knockback(world: &mut World, ctx: &SystemCtx) {
    let Some(hero) = world
        .query_ids::<(&CharacterMotor,)>()
        .next()
        .map(|(entity, _)| entity)
    else {
        return;
    };
    let frame = ctx.game_frame.as_u64();
    if frame == 0 {
        let _ = push_character(world, hero, [20.0, 0.0, 0.0]);
    }
    let _ = move_character(world, hero, [0.0, -0.1, 0.0]);
    if frame.is_multiple_of(10) {
        let feet_x = world
            .get::<Transform>(hero)
            .ok()
            .flatten()
            .map(|t| t.translation[0]);
        let push = world
            .get::<CharacterMotorState>(hero)
            .ok()
            .flatten()
            .map(|state| state.push);
        println!("frame {frame:>3}: feet x {feet_x:?} push {push:?}");
    }
}

const SCENE: &str = "\
format: 1
seed: 5
physics:
  space: free
entities:
  - name: floor
    components:
      Transform:
        translation:
          - 0.0
          - -0.5
          - 0.0
      Collider:
        shape:
          box:
            half_extents:
              - 20.0
              - 0.5
              - 20.0
        body: static
  - name: wall
    components:
      Transform:
        translation:
          - 3.5
          - 1.0
          - 0.0
      Collider:
        shape:
          box:
            half_extents:
              - 0.5
              - 2.0
              - 5.0
        body: static
  - name: hero
    components:
      Transform:
        translation:
          - 0.0
          - 0.6
          - 0.0
      CharacterMotor:
        radius: 0.28
        height: 0.9
";

fn main() -> ExitCode {
    let root: PathBuf =
        std::env::temp_dir().join(format!("ludion-motor-push-example-{}", std::process::id()));
    if let Err(error) = std::fs::create_dir_all(&root) {
        eprintln!("could not create the project directory: {error}");
        return ExitCode::FAILURE;
    }
    let built = Engine::builder()
        .project_root(&root)
        .system("knockback", knockback)
        .build();
    let mut engine = match built {
        Ok(engine) => engine,
        Err(error) => {
            eprintln!("{error:?}");
            return ExitCode::FAILURE;
        }
    };
    if let Err(diagnostics) = engine.load_inline_scene(SCENE) {
        for diagnostic in diagnostics {
            eprintln!("{diagnostic}");
        }
        return ExitCode::FAILURE;
    }
    for _ in 0..90 {
        engine.advance_live();
    }
    let _ = std::fs::remove_dir_all(&root);
    ExitCode::SUCCESS
}
