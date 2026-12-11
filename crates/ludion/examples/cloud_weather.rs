//! **Cloud weather** — the sky turns from clear to storm and back while the wind wanders, and the
//! cloud shadows follow.
//!
//! **The game owns the weather.** The scene authors `drift: [0, 0]` and a sim system writes the
//! [`Clouds`] on the [`Environment`]: it eases `cover` and `color` toward the current front and
//! integrates `offset` from a wind that varies. Changing `drift` during play would move the whole
//! field by the change times the seconds elapsed; integrating `offset` moves it only by what the
//! wind blew. The value is wrapped to [`Clouds::period_metres`], so it stays small however long the
//! game runs (`ludion docs clouds`).
//!
//! Everything above the `main` divider is copyable into a real game.
//!
//! Run it headless (prints the weather every few seconds):
//!
//! ```text
//! cargo run -p ludion --example cloud_weather
//! ```

use ludion::prelude::*;
use std::process::ExitCode;

// --- The game (copyable) -------------------------------------------------------------------------

/// One kind of sky the weather eases toward.
pub struct Front {
    pub cover: f32,
    pub color: [f32; 3],
}

/// A few bright clouds.
pub const CLEAR: Front = Front {
    cover: 0.2,
    color: [0.55, 0.57, 0.6],
};

/// A dark, cool overcast.
pub const STORM: Front = Front {
    cover: 0.9,
    color: [0.12, 0.14, 0.18],
};

/// Game seconds each front lasts: clear first, then storm, alternating.
pub const FRONT_SECONDS: f32 = 20.0;

/// The easing time constant: after this long, about two thirds of a change has happened.
const EASE_SECONDS: f32 = 2.0;

/// Metres per second along world `x` and `z` at `seconds` of game time: the speed and the heading
/// both wander.
fn wind(seconds: f32) -> [f32; 2] {
    let speed = 8.0 + 5.0 * math::sin(seconds * 0.21);
    let heading = 0.4 + 0.9 * math::sin(seconds * 0.13);
    [speed * math::cos(heading), speed * math::sin(heading)]
}

/// `metres` wrapped to `[0, period)`.
pub fn wrap(metres: f32, period: f32) -> f32 {
    let wrapped = metres.rem_euclid(period);
    // A tiny negative value rounds up to `period` itself.
    if wrapped < period { wrapped } else { 0.0 }
}

/// Eases the sky toward the current front and carries the cloud field downwind. A held clock has
/// `game_dt == 0`, so the weather holds with the game. `scale`, `altitude` and `seed` stay as the
/// scene authored them: changing one jumps the field.
fn weather(world: &mut World, ctx: &SystemCtx) {
    let seconds = ctx.game_time.seconds() as f32;
    let front = if ((seconds / FRONT_SECONDS) as u32).is_multiple_of(2) {
        CLEAR
    } else {
        STORM
    };
    let Some(clouds) = world
        .single_get_mut::<Environment>()
        .and_then(|environment| environment.clouds.as_mut())
    else {
        return;
    };

    // The same fraction of the remaining gap per second, whatever the tick rate.
    let k = 1.0 - math::exp(-ctx.game_dt / EASE_SECONDS);
    clouds.cover += (front.cover - clouds.cover) * k;
    for (channel, target) in clouds.color.iter_mut().zip(front.color) {
        *channel += (target - *channel) * k;
    }

    let period = clouds.period_metres();
    for (offset, speed) in clouds.offset.iter_mut().zip(wind(seconds)) {
        *offset = wrap(*offset + speed * ctx.game_dt, period);
    }
}

/// The game: one system. A real game's `main` is `ludion::run(game())`.
pub fn game() -> EngineBuilder {
    Engine::builder().system("weather", weather)
}

/// A camera, a sun and a cloud layer with no `drift` of its own.
pub const SCENE: &str = "\
format: 1
seed: 1
entities:
  - name: camera
    components:
      Transform:
        translation:
          - 0.0
          - 20.0
          - 0.0
      Camera: {}
  - name: environment
    components:
      Environment:
        clouds:
          cover: 0.5
          scale: 220.0
          drift:
            - 0.0
            - 0.0
          altitude: 280.0
  - name: sun
    components:
      DirectionalLight:
        direction:
          - 0.35
          - -0.6
          - 0.7
";

// --- Headless demo `main` ------------------------------------------------------------------------

/// The weather after one tick.
pub struct Sample {
    pub hash: WorldHash,
    pub clouds: Clouds,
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
            Sample {
                hash: engine.world_hash().expect("the world hashes"),
                clouds: engine
                    .world()
                    .single_get::<Environment>()
                    .and_then(|environment| environment.clouds)
                    .expect("the scene has clouds"),
            }
        })
        .collect()
}

/// Runs 25 seconds, past the change from clear to storm. Deterministic, no window.
fn main() -> ExitCode {
    let mut engine = match game().build() {
        Ok(engine) => engine,
        Err(diagnostic) => {
            eprintln!("{diagnostic}");
            return ExitCode::FAILURE;
        }
    };
    load(&mut engine);
    let samples = run(&mut engine, 1500);

    for (index, sample) in samples.iter().enumerate().skip(149).step_by(150) {
        let Clouds { cover, offset, .. } = sample.clouds;
        println!(
            "tick {:>4}  cover {cover:.2}  offset [{:>8.1}, {:>8.1}] m",
            index + 1,
            offset[0],
            offset[1]
        );
    }

    let stormed = samples
        .last()
        .is_some_and(|sample| sample.clouds.cover > STORM.cover - 0.1);
    let wrapped = samples.iter().all(|sample| {
        let period = sample.clouds.period_metres();
        sample
            .clouds
            .offset
            .iter()
            .all(|metres| (0.0..period).contains(metres))
    });
    if !stormed || !wrapped {
        eprintln!("expected the storm to arrive and the offset to stay within one period");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}
