//! **Sky bodies** — a planet in the sky that comes closer every tick.
//!
//! **The game owns the motion.** A [`SkyBody`] is a disc at infinity: it has a direction and an
//! angular size, no distance and no parallax. A game that travels toward one writes both fields
//! from its own model of where it is: a sphere of radius `r` at distance `d` covers
//! `2 · asin(r / d)`. Once the disc is wide enough to need parallax and a surface, the game places a
//! real mesh and hides the body with `Visibility`; this example only reports when that would be
//! (`ludion docs sky-bodies`).
//!
//! Everything above the `main` divider is copyable into a real game.
//!
//! Run it headless (prints the planet every few seconds):
//!
//! ```text
//! cargo run -p ludion --example sky_bodies
//! ```

use ludion::prelude::*;
use std::process::ExitCode;

// --- The game (copyable) -------------------------------------------------------------------------

/// The planet's radius, in the game's own units (here kilometres).
pub const PLANET_RADIUS_KM: f32 = 1_000.0;

/// The distance to the planet's centre at game time zero.
pub const START_KM: f32 = 40_000.0;

/// The approach ends here.
pub const NEAREST_KM: f32 = 2_500.0;

/// Kilometres closed per game second.
pub const SPEED_KM_S: f32 = 700.0;

/// Past this angular size a game would swap the body for a mesh.
pub const SWAP_DEG: f32 = 30.0;

/// The planet's bearing at time zero, in radians from `-z` toward `+x`.
const BEARING: f32 = -0.35;

/// Radians per game second the bearing turns, as the planet is passed.
const BEARING_RATE: f32 = 0.008;

/// The direction's height over its unit horizontal part.
const RISE: f32 = 0.3;

/// The first entity named `name`.
pub fn find(world: &World, name: &str) -> Option<EntityId> {
    world
        .entities()
        .find(|&id| matches!(world.get::<Name>(id), Ok(Some(n)) if n.0 == name))
}

/// Writes the planet's size and direction from game time. A held clock repeats its last values.
fn approach(world: &mut World, ctx: &SystemCtx) {
    let seconds = ctx.game_time.seconds() as f32;
    let Some(planet) = find(world, "planet") else {
        return;
    };
    let Ok(Some(body)) = world.get_mut::<SkyBody>(planet) else {
        return;
    };
    let distance = (START_KM - SPEED_KM_S * seconds).max(NEAREST_KM);
    body.angular_size_deg = 2.0 * math::asin(PLANET_RADIUS_KM / distance).to_degrees();
    let bearing = BEARING + BEARING_RATE * seconds;
    body.direction = [math::sin(bearing), RISE, -math::cos(bearing)];
}

/// The game: one system. A real game's `main` is `ludion::run(game())`.
pub fn game() -> EngineBuilder {
    Engine::builder().system("approach", approach)
}

/// Stars, a sun that follows the light, a lit planet and a small moon. The follower replaces the
/// sky's authored sun disc, so there is no `sun_disc_size`.
pub const SCENE: &str = "\
format: 1
seed: 1
entities:
  - name: camera
    components:
      Transform:
        rotation:
          - 15.0
          - 0.0
          - 0.0
      Camera: {}
  - name: environment
    components:
      Environment:
        sky_zenith:
          - 0.004
          - 0.006
          - 0.016
        sky_horizon:
          - 0.016
          - 0.022
          - 0.045
        stars:
          seed: 7
          density: 0.6
          brightness: 4.0
  - name: light
    components:
      DirectionalLight:
        direction:
          - -0.8
          - -0.35
          - 0.5
        angular_radius: 1.0
  - name: sun
    components:
      SkyBody:
        angular_size_deg: 2.0
        colors:
          - - 8.0
            - 7.0
            - 5.0
          - - 5.0
            - 3.5
            - 2.0
        follows_light: true
  - name: planet
    components:
      SkyBody:
        shading: lit
        colors:
          - - 0.5
            - 0.3
            - 0.18
          - - 0.004
            - 0.005
            - 0.01
        rim:
          color:
            - 0.3
            - 0.5
            - 0.9
          width: 0.08
  - name: moon
    components:
      SkyBody:
        direction:
          - 0.45
          - 0.4
          - -1.0
        angular_size_deg: 3.0
        shading: lit
        colors:
          - - 0.4
            - 0.4
            - 0.42
          - - 0.004
            - 0.004
            - 0.006
";

// --- Headless demo `main` ------------------------------------------------------------------------

/// The planet after one tick.
pub struct Sample {
    pub hash: WorldHash,
    pub planet: SkyBody,
}

/// Loads [`SCENE`] into `engine`.
pub fn load(engine: &mut Engine) {
    engine.load_inline_scene(SCENE).expect("the scene loads");
}

/// Steps `ticks` one at a time and records each.
pub fn run(engine: &mut Engine, ticks: u32) -> Vec<Sample> {
    (0..ticks)
        .map(|_| {
            engine
                .execute(Command::SimStep(command::SimStepParams {
                    ticks: 1,
                    hash: false,
                }))
                .expect("the sim steps");
            let world = engine.world();
            let planet = find(world, "planet").expect("the scene has a planet");
            Sample {
                planet: *world
                    .get::<SkyBody>(planet)
                    .ok()
                    .flatten()
                    .expect("the planet is a sky body"),
                hash: engine.world_hash().expect("the world hashes"),
            }
        })
        .collect()
}

/// Runs one minute of approach. Deterministic, no window.
fn main() -> ExitCode {
    let mut engine = match game().build() {
        Ok(engine) => engine,
        Err(diagnostic) => {
            eprintln!("{diagnostic}");
            return ExitCode::FAILURE;
        }
    };
    load(&mut engine);
    let samples = run(&mut engine, 3600);

    for (index, sample) in samples.iter().enumerate().skip(599).step_by(600) {
        println!(
            "tick {:>4}  size {:>5.2} deg",
            index + 1,
            sample.planet.angular_size_deg
        );
    }

    let Some(swap) = samples
        .iter()
        .position(|sample| sample.planet.angular_size_deg > SWAP_DEG)
    else {
        eprintln!("expected the planet to grow past {SWAP_DEG} degrees");
        return ExitCode::FAILURE;
    };
    println!(
        "tick {}: past {SWAP_DEG} deg, a game would swap in a mesh here",
        swap + 1
    );
    ExitCode::SUCCESS
}
