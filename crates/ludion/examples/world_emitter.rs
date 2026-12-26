//! **Particles that stay where they were released** — an entity circles at 30 m/s carrying a
//! `space: world` [`ParticleEmitter`], and the game writes the emitter's `rate`, size and colour live
//! each tick.
//!
//! A released particle keeps the place and the look it was released with: the writes reach only the
//! particles released after them. So an effect that comes and goes is one emitter whose `rate` the
//! game writes, with `rate: 0.0` to stop, not an emitter added and removed (which drops its
//! particles with it).
//!
//! The release history is sampled once per tick and is not sim state, so a world emitter starts
//! empty at load: render with `--frames`.
//!
//! Everything above the `main` divider is copyable into a real game.
//!
//! Run it headless (prints the particle count and the first particle's place):
//!
//! ```text
//! cargo run -p ludion --example world_emitter
//! ```

use ludion::math;
use ludion::prelude::*;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::process::ExitCode;

// --- The game (copyable) -------------------------------------------------------------------------

/// Marks the entity that `drive` moves and whose emitter it writes.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Mover {}

/// The circle's radius in metres and the speed along it in metres per second.
const RADIUS_M: f64 = 10.0;
const SPEED_M_S: f64 = 30.0;

/// Particles per second in the busy and the quiet second of each two-second cycle.
const BUSY_RATE: f32 = 120.0;
const QUIET_RATE: f32 = 30.0;

/// Moves every [`Mover`] and writes what its emitter releases this tick.
fn drive(world: &mut World, ctx: &SystemCtx) {
    let seconds = ctx.game_time.seconds();
    let angle = (seconds * SPEED_M_S / RADIUS_M) as f32;
    let position = [
        (RADIUS_M as f32) * math::cos(angle),
        1.0,
        (RADIUS_M as f32) * math::sin(angle),
    ];
    let busy = (seconds as u64).is_multiple_of(2);
    let movers: Vec<EntityId> = world.query_ids::<(&Mover,)>().map(|(id, _)| id).collect();
    for mover in movers {
        if let Some(transform) = world.component_mut::<Transform>(mover) {
            transform.translation = position;
        }
        if let Some(emitter) = world.component_mut::<ParticleEmitter>(mover) {
            emitter.rate = if busy { BUSY_RATE } else { QUIET_RATE };
            emitter.start_size = if busy { 0.8 } else { 0.3 };
            emitter.end_size = emitter.start_size;
            emitter.start_color = if busy {
                [0.9, 0.9, 0.9, 0.6]
            } else {
                [0.9, 0.5, 0.2, 0.6]
            };
        }
    }
}

/// The game: move the point and write its emitter.
pub fn game() -> EngineBuilder {
    Engine::builder()
        .components(|registry| registry.register::<Mover>("Mover"))
        .system("drive", drive)
        .query::<(&Mover,)>()
        .query::<(&mut Transform,)>()
        .query::<(&mut ParticleEmitter,)>()
}

/// A camera above the circle and the `mover`. `speed: [0, 0]` keeps each particle exactly on the
/// line travelled, and the long `life` keeps all of them alive for the whole run.
pub const SCENE: &str = "\
format: 1
seed: 1
entities:
  - name: camera
    components:
      Transform:
        translation:
          - 0.0
          - 18.0
          - 18.0
        rotation:
          - -45.0
          - 0.0
          - 0.0
      Camera:
        projection:
          type: perspective
          fov_y_deg: 50.0
  - name: mover
    components:
      Transform:
        translation:
          - 10.0
          - 1.0
          - 0.0
      Mover: {}
      ParticleEmitter:
        space: world
        life:
          - 10.0
          - 10.0
        speed:
          - 0.0
          - 0.0
";

// --- Headless demo `main` ------------------------------------------------------------------------

fn main() -> ExitCode {
    let mut engine = match game().build() {
        Ok(engine) => engine,
        Err(diagnostic) => {
            eprintln!("{diagnostic}");
            return ExitCode::FAILURE;
        }
    };
    if let Err(diagnostics) = engine.load_inline_scene(SCENE) {
        for diagnostic in diagnostics {
            eprintln!("{diagnostic}");
        }
        return ExitCode::FAILURE;
    }

    let (mut first, mut moved, mut last) = (None, false, 0);
    let mut added = Vec::new();
    for tick in 1..=180 {
        engine.advance_live();
        if tick % 30 != 0 {
            continue;
        }
        let (scene, _) = engine.extract_present_scene().expect("the scene extracts");
        let count = scene.particles.len();
        // The oldest particle comes first.
        let Some(oldest) = scene.particles.first() else {
            eprintln!("tick {tick}: nothing released");
            return ExitCode::FAILURE;
        };
        let place = oldest.center.to_array();
        moved |= *first.get_or_insert(place) != place;
        added.push(count - last);
        println!(
            "tick {tick:3}: {count:3} particles (+{:2}), the first at {place:?}",
            count - last
        );
        last = count;
    }

    // Seconds one and three are busy, second two is quiet.
    if moved || added[2] >= added[1] || added[4] <= added[3] {
        eprintln!("expected a still first particle and a count that follows the rate: {added:?}");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}
