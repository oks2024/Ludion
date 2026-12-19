//! **Flyers: one pursues another round a static pillar.**
//!
//! A runner orbits a pillar. A chaser starts on the far side, so its straight line to the runner crosses
//! the pillar: it predicts where the runner will be (`pursue`), turns clear of the pillar (`avoidance`), and
//! holds station once it arrives. Both bodies fly on a `ThrustMotor` held to the xz plane; the game's only
//! part is to hand `NavSteering.velocity` to `move_thrust`.
//!
//! Run it headless (prints when the chaser catches, how long it holds station and how close it came to the
//! pillar and to the runner):
//!
//! ```text
//! cargo run -p ludion --example nav_flyers
//! ```

use ludion::prelude::*;
use std::process::ExitCode;

// --- The game (copyable) -------------------------------------------------------------------------

fn game() -> EngineBuilder {
    Engine::builder()
        .system(
            "spatial3d_rebuild",
            spatial3d::rebuild::<Transform, TransformHierarchy>,
        )
        .system("nav_steer", nav_steer)
        .system("mover", mover)
}

/// Flies each body at its steering velocity, nose first; registered after `nav_steer`.
fn mover(world: &mut World, _ctx: &SystemCtx) {
    let mut bodies: Vec<_> = world
        .query_ids::<(&NavSteering, &ThrustMotor)>()
        .map(|(id, (steering, _))| (id, steering.velocity))
        .collect();
    bodies.sort_by_key(|(id, _)| *id);
    for (id, velocity) in bodies {
        let intent = ThrustIntent {
            linear: ThrustLinear::Velocity(velocity),
            turn: ThrustTurn::Face {
                direction: velocity,
                up: Some([0.0, 1.0, 0.0]),
            },
        };
        // The world's first tick returns `NoPhysicsWorld`.
        let _ = move_thrust(world, id, intent);
    }
}

// --- Harness (not part of the game) ---------------------------------------------------------------

const RADIUS: f32 = 0.5;
const ARRIVE_RADIUS: f32 = 1.5;
const PILLAR_HALF: [f32; 3] = [2.0, 4.0, 2.0];
const TICKS: u32 = 900;

/// The chaser has caught within this: `arrive_radius` plus room for the motors to settle.
pub const CAUGHT_WITHIN: f32 = ARRIVE_RADIUS + 0.25;
/// Ten seconds: the trip round the pillar with room to spare.
pub const CATCH_BY_TICK: u32 = 600;
/// Well above the motor's skin width, so the chaser steered round the pillar and did not slide along it.
pub const MIN_CLEARANCE: f32 = 0.1;
/// The two bodies touch at twice the radius; a little less is solver slack.
pub const MIN_SEPARATION: f32 = 2.0 * RADIUS - 0.1;

/// What one run measured.
#[derive(Debug, PartialEq)]
pub struct Outcome {
    /// The first tick the chaser was within [`CAUGHT_WITHIN`] of the runner.
    pub caught_tick: Option<u32>,
    /// The smallest gap between the chaser's surface and the pillar.
    pub closest_to_pillar: f32,
    /// The smallest distance between the two centres.
    pub closest_to_runner: f32,
    /// Ticks, up to the last one, that the chaser stayed within [`CAUGHT_WITHIN`] without a break.
    pub held_ticks: u32,
}

impl Outcome {
    /// Caught in time, held for the rest of the run, and touched neither the pillar nor the runner.
    pub fn passes(&self) -> bool {
        self.caught_tick
            .is_some_and(|t| t <= CATCH_BY_TICK && self.held_ticks == TICKS - t + 1)
            && self.closest_to_pillar >= MIN_CLEARANCE
            && self.closest_to_runner >= MIN_SEPARATION
    }
}

/// A flying body: a kinematic sphere on a motor held to the xz plane, seen by the other's avoidance.
fn flyer(name: &str, at: [f32; 3], agent: &str) -> String {
    format!(
        "  - name: {name}
    components:
      Transform:
        translation:
          - {:?}
          - {:?}
          - {:?}
      Collider:
        shape:
          sphere:
            radius: {RADIUS:?}
        body: kinematic
      ThrustMotor:
        max_speed: 8.0
        acceleration: 30.0
        grip: 8.0
        turn_rate_deg: 540.0
        plane:
          axes: xz
          at: 0.0
      SpatialVolume:
        layers: 2
      NavAgent:
        flying: true
        neighbor_layers: 2
{agent}",
        at[0], at[1], at[2]
    )
}

/// The pillar, the runner (scene entity 1, which the chaser targets) and the chaser.
fn scene() -> String {
    let [x, y, z] = PILLAR_HALF;
    let pillar = format!(
        "format: 1
seed: 1
physics:
  space: free
entities:
  - name: pillar
    components:
      Transform: {{}}
      Collider:
        shape:
          box:
            half_extents:
              - {x:?}
              - {y:?}
              - {z:?}
        body: static
"
    );
    let runner = flyer(
        "runner",
        [6.0, 0.0, 0.0],
        &format!(
            "        behaviour: orbit
        speed: 3.0
        orbit_radius: 6.0
        avoidance:
          radius: {RADIUS:?}
          priority: 1
"
        ),
    );
    let chaser = flyer(
        "chaser",
        [-10.0, 0.0, 0.5],
        &format!(
            "        behaviour: pursue
        target_entity:
          index: 1
          generation: 0
        speed: 5.0
        arrive_radius: {ARRIVE_RADIUS:?}
        turn_rate_deg: 180.0
        avoidance:
          radius: {RADIUS:?}
"
        ),
    );
    pillar + &runner + &chaser
}

/// Distance from `p` to the pillar's box, which is centred at the origin.
fn to_pillar(p: [f32; 3]) -> f32 {
    let out: [f32; 3] = std::array::from_fn(|i| (p[i].abs() - PILLAR_HALF[i]).max(0.0));
    ludion::math::sqrt(out[0] * out[0] + out[1] * out[1] + out[2] * out[2])
}

/// Flies the scene for a fixed number of ticks and measures the chaser on each.
pub fn run() -> Result<Outcome, String> {
    let mut engine = game().build().map_err(|d| d.to_string())?;
    engine
        .load_inline_scene(&scene())
        .map_err(|all| all.iter().map(ToString::to_string).collect::<String>())?;
    let mut ids: Vec<EntityId> = engine
        .world_mut()
        .query_ids::<(&NavAgent,)>()
        .map(|(id, _)| id)
        .collect();
    ids.sort();
    let [runner, chaser] = ids[..] else {
        return Err("expected two flyers".to_string());
    };
    let at = |engine: &Engine, id| match engine.world().get::<Transform>(id) {
        Ok(Some(transform)) => Ok(transform.translation),
        _ => Err("a flyer has no pose".to_string()),
    };
    let mut outcome = Outcome {
        caught_tick: None,
        closest_to_pillar: f32::MAX,
        closest_to_runner: f32::MAX,
        held_ticks: 0,
    };
    for tick in 1..=TICKS {
        engine.advance_live();
        let (a, b) = (at(&engine, chaser)?, at(&engine, runner)?);
        let apart = ludion::math::hypot(a[0] - b[0], a[2] - b[2]);
        outcome.closest_to_pillar = outcome.closest_to_pillar.min(to_pillar(a) - RADIUS);
        outcome.closest_to_runner = outcome.closest_to_runner.min(apart);
        if apart <= CAUGHT_WITHIN {
            outcome.caught_tick.get_or_insert(tick);
            outcome.held_ticks += 1;
        } else {
            outcome.held_ticks = 0;
        }
    }
    Ok(outcome)
}

fn main() -> ExitCode {
    let outcome = match run() {
        Ok(outcome) => outcome,
        Err(error) => {
            eprintln!("{error}");
            return ExitCode::FAILURE;
        }
    };
    let caught = outcome
        .caught_tick
        .map_or("never".to_string(), |t| format!("at tick {t}"));
    println!(
        "caught {caught}, held {} ticks; closest to the pillar {:.2} m, to the runner {:.2} m",
        outcome.held_ticks, outcome.closest_to_pillar, outcome.closest_to_runner
    );
    if outcome.passes() {
        ExitCode::SUCCESS
    } else {
        eprintln!("the chaser did not catch, hold station and keep clear");
        ExitCode::FAILURE
    }
}
