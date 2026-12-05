//! **Weapon trails** — two blades swing back and forth, each with two sockets (`tip` and `base`)
//! parented to it, and a `Trail` on each blade draws the fading band the sockets sweep: the left
//! one with the defaults (additive white, 0.15 s), the right one `blend: alpha` in orange.
//!
//! **Nothing to schedule.** `ludion::trail::register` opts the component in; the engine samples
//! every trail's sockets once per tick at the frame boundary and hands the renderer a strip of raw
//! points, newest first, each aged in gameplay seconds. The game only moves the blade: `swing`
//! turns every `Swing` entity from −80° to 80° and back, as a closed form of gameplay time, so a
//! slowed clock (`slow`, scaling by the [`SlowMotion`] resource) slows the blade and packs the
//! samples closer: the band keeps its length and gains points.
//!
//! In a real game the sockets are children of the weapon's joint (`Parent` + `ParentJoint`,
//! `ludion docs character-sockets`); here a plain parent stands in for the rig.
//!
//! Everything above the `main` divider is copyable into a real game.
//!
//! Run it headless (prints each trail's strip points per tick):
//!
//! ```text
//! cargo run -p ludion --example weapon_trail
//! ```

use ludion::prelude::*;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::process::ExitCode;

// --- The game (copyable) -------------------------------------------------------------------------

/// Marks a blade that `swing` turns about +Y.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Swing {}

/// The gameplay-time scale `slow` asks for every frame; `1.0` (or no resource) runs at full speed.
pub struct SlowMotion(pub f32);

/// The swing's half arc in degrees, and its angular speed in degrees per gameplay second.
const HALF_ARC_DEG: f64 = 80.0;
const SPEED_DEG_PER_S: f64 = 480.0;

/// The blade's yaw at gameplay second `t`: a ping-pong between −80° and 80°.
fn swing_yaw(t: f64) -> f32 {
    let arc = 2.0 * HALF_ARC_DEG;
    let travel = (t * SPEED_DEG_PER_S) % (2.0 * arc);
    let along = if travel < arc {
        travel
    } else {
        2.0 * arc - travel
    };
    (along - HALF_ARC_DEG) as f32
}

/// Asks the game clock for [`SlowMotion`]'s scale, every frame it is below 1.
fn slow(world: &mut World, _ctx: &SystemCtx) {
    let Some(&SlowMotion(scale)) = world.resource::<SlowMotion>() else {
        return;
    };
    if scale < 1.0
        && let Some(clock) = world.resource_mut::<GameClock>()
    {
        clock.scale(scale);
    }
}

/// Turns every [`Swing`] blade to its yaw at this tick's gameplay instant.
fn swing(world: &mut World, ctx: &SystemCtx) {
    let yaw = swing_yaw(ctx.game_time.seconds());
    let blades: Vec<EntityId> = world.query_ids::<(&Swing,)>().map(|(id, _)| id).collect();
    for blade in blades {
        if let Some(transform) = world.component_mut::<Transform>(blade) {
            transform.rotation[1] = yaw;
        }
    }
}

/// The game: opt the trail in, slow the clock on request, swing the blades.
pub fn game() -> EngineBuilder {
    Engine::builder()
        .components(|registry| {
            registry.register::<Swing>("Swing")?;
            ludion::trail::register(registry)
        })
        .system("slow", slow)
        .system("swing", swing)
        .query::<(&Swing,)>()
        .query::<(&mut Transform,)>()
}

/// Two blades 3 m apart. Each blade (indices 0 and 3) carries the `Trail`; its `tip` socket sits
/// 1.5 m out along +Z and its `base` 0.5 m out, both children of the blade.
pub const SCENE: &str = "\
format: 1
seed: 1
entities:
  - name: blade_additive
    components:
      Transform:
        translation:
          - -1.5
          - 1.0
          - 0.0
      Swing: {}
      Trail:
        tip:
          index: 1
          generation: 0
        base:
          index: 2
          generation: 0
  - name: tip_additive
    components:
      Transform:
        translation:
          - 0.0
          - 0.0
          - 1.5
      Parent:
        index: 0
        generation: 0
  - name: base_additive
    components:
      Transform:
        translation:
          - 0.0
          - 0.0
          - 0.5
      Parent:
        index: 0
        generation: 0
  - name: blade_alpha
    components:
      Transform:
        translation:
          - 1.5
          - 1.0
          - 0.0
      Swing: {}
      Trail:
        tip:
          index: 4
          generation: 0
        base:
          index: 5
          generation: 0
        color:
          - 1.0
          - 0.5
          - 0.1
          - 0.8
        blend: alpha
  - name: tip_alpha
    components:
      Transform:
        translation:
          - 0.0
          - 0.0
          - 1.5
      Parent:
        index: 3
        generation: 0
  - name: base_alpha
    components:
      Transform:
        translation:
          - 0.0
          - 0.0
          - 0.5
      Parent:
        index: 3
        generation: 0
";

/// Builds the game on [`SCENE`] with the clock scaled by `scale` (`1.0` for full speed).
///
/// # Errors
/// The build or scene diagnostics.
pub fn build(scale: f32) -> Result<Engine, Vec<Diagnostic>> {
    let mut engine = game().build().map_err(|diagnostic| vec![diagnostic])?;
    engine.load_inline_scene(SCENE)?;
    engine.world_mut().insert_resource(SlowMotion(scale));
    Ok(engine)
}

/// One extracted point of a strip: the tip and base socket points and the sample's age in gameplay
/// seconds.
pub type StripPoint = ([f32; 3], [f32; 3], f32);

/// The strips the renderer would draw this tick, one per visible trail with at least two samples,
/// in entity order, each newest point first.
pub fn strips(engine: &mut Engine) -> Vec<Vec<StripPoint>> {
    let (scene, _) = engine.extract_present_scene().expect("the scene extracts");
    scene
        .trails
        .iter()
        .map(|strip| {
            strip
                .points
                .iter()
                .map(|p| (p.tip, p.base, p.age))
                .collect()
        })
        .collect()
}

// --- Headless demo `main` ------------------------------------------------------------------------

fn main() -> ExitCode {
    let mut engine = match build(1.0) {
        Ok(engine) => engine,
        Err(diagnostics) => {
            for diagnostic in diagnostics {
                eprintln!("{diagnostic}");
            }
            return ExitCode::FAILURE;
        }
    };
    for tick in 1..=20 {
        engine.advance_live();
        let counts: Vec<usize> = strips(&mut engine).iter().map(Vec::len).collect();
        println!("tick {tick:2}: strip points {counts:?}");
    }
    let last = strips(&mut engine);
    if last.len() != 2 || last.iter().any(|strip| strip.len() < 2) {
        eprintln!("expected two drawn strips once the blades swing");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}
