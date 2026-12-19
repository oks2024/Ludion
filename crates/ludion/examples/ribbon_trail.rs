//! **A ribbon behind a moving point** — a small cube circles at 1 rev/s with a gentle bob, and a
//! one-point `Trail` (`tip` and `width`, no `base`) draws the ribbon it leaves: 0.3 m wide at the
//! head, tapering to a point over 1 s of gameplay time, fading from a bright HDR blue to a dim
//! violet.
//!
//! **Nothing to schedule.** `ludion::trail::register` opts the component in; the engine samples the
//! point once per tick at the frame boundary. The game only moves it: `drive` places every `Mover`
//! on a closed-form circle of gameplay time.
//!
//! The `Trail` sits on a still entity of its own, naming the mover as `tip`: a `tip` cannot refer to
//! the entity that carries the `Trail`.
//!
//! Everything above the `main` divider is copyable into a real game.
//!
//! Run it headless (prints the strip's point count):
//!
//! ```text
//! cargo run -p ludion --example ribbon_trail
//! ```

use ludion::math;
use ludion::prelude::*;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::process::ExitCode;

// --- The game (copyable) -------------------------------------------------------------------------

/// Marks the point that `drive` moves.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Mover {}

/// The circle's radius and the bob's amplitude, in metres, and its centre height.
const RADIUS_M: f64 = 2.0;
const BOB_M: f64 = 0.3;
const HEIGHT_M: f64 = 1.5;

/// The mover's position at gameplay second `t`: one turn a second, two bobs a turn.
fn mover_position(t: f64) -> [f32; 3] {
    let turn = t * std::f64::consts::TAU;
    let x = RADIUS_M * f64::from(math::cos(turn as f32));
    let z = RADIUS_M * f64::from(math::sin(turn as f32));
    let y = HEIGHT_M + BOB_M * f64::from(math::sin((2.0 * turn) as f32));
    [x as f32, y as f32, z as f32]
}

/// Places every [`Mover`] at this tick's gameplay instant.
fn drive(world: &mut World, ctx: &SystemCtx) {
    let position = mover_position(ctx.game_time.seconds());
    let movers: Vec<EntityId> = world.query_ids::<(&Mover,)>().map(|(id, _)| id).collect();
    for mover in movers {
        if let Some(transform) = world.component_mut::<Transform>(mover) {
            transform.translation = position;
        }
    }
}

/// The game: opt the trail in and move the point.
pub fn game() -> EngineBuilder {
    Engine::builder()
        .components(|registry| {
            registry.register::<Mover>("Mover")?;
            ludion::trail::register(registry)
        })
        .system("drive", drive)
        .query::<(&Mover,)>()
        .query::<(&mut Transform,)>()
}

/// A camera looking down on the circle, the still `trail` entity (index 0) and the `mover`
/// (index 1) it follows.
pub const SCENE: &str = "\
format: 1
seed: 1
entities:
  - name: trail
    components:
      Transform: {}
      Trail:
        tip:
          index: 1
          generation: 0
        width: 0.3
        end_width: 0.0
        life: 1.0
        color:
          - 1.0
          - 2.0
          - 5.0
          - 1.0
        end_color:
          - 0.6
          - 0.1
          - 0.8
          - 0.0
  - name: mover
    components:
      Transform:
        translation:
          - 2.0
          - 1.5
          - 0.0
        scale:
          - 0.15
          - 0.15
          - 0.15
      Mover: {}
      Mesh:
        shape: cube
        color:
          - 0.9
          - 0.9
          - 1.0
          - 1.0
  - name: camera
    components:
      Transform:
        translation:
          - 0.0
          - 5.0
          - 4.5
        rotation:
          - -38.0
          - 0.0
          - 0.0
      Camera:
        projection:
          type: perspective
          fov_y_deg: 50.0
";

/// Builds the game on [`SCENE`].
///
/// # Errors
/// The build or scene diagnostics.
pub fn build() -> Result<Engine, Vec<Diagnostic>> {
    let mut engine = game().build().map_err(|diagnostic| vec![diagnostic])?;
    engine.load_inline_scene(SCENE)?;
    Ok(engine)
}

/// One extracted strip: its points newest first as the two socket points (equal for a ribbon,
/// which the renderer spreads around it) and the age in gameplay seconds, and the ribbon's head and
/// tail widths.
#[derive(Debug)]
pub struct Strip {
    pub points: Vec<([f32; 3], [f32; 3], f32)>,
    pub ribbon: Option<(f32, f32)>,
}

/// The strips the renderer would draw this tick, one per visible trail with at least two samples.
pub fn strips(engine: &mut Engine) -> Vec<Strip> {
    let (scene, _) = engine.extract_present_scene().expect("the scene extracts");
    scene
        .trails
        .iter()
        .map(|strip| Strip {
            points: strip
                .points
                .iter()
                .map(|p| (p.tip, p.base, p.age))
                .collect(),
            ribbon: strip.ribbon.map(|r| (r.width, r.end_width)),
        })
        .collect()
}

// --- Headless demo `main` ------------------------------------------------------------------------

/// The `life` [`SCENE`] gives its trail, in seconds.
const LIFE_S: f32 = 1.0;

fn main() -> ExitCode {
    let mut engine = match build() {
        Ok(engine) => engine,
        Err(diagnostics) => {
            for diagnostic in diagnostics {
                eprintln!("{diagnostic}");
            }
            return ExitCode::FAILURE;
        }
    };
    for tick in 1..=90 {
        engine.advance_live();
        if tick % 15 == 0 {
            let counts: Vec<usize> = strips(&mut engine).iter().map(|s| s.points.len()).collect();
            println!("tick {tick:2}: strip points {counts:?}");
        }
    }
    let last = strips(&mut engine);
    let drawn = matches!(last.as_slice(), [strip] if strip.points.len() >= 2
        && strip.ribbon.is_some()
        && strip.points.last().is_some_and(|p| p.2 >= LIFE_S));
    if !drawn {
        eprintln!("expected one ribbon reaching its life: {last:?}");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}
