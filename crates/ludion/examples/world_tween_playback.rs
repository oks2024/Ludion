//! A transport for world motion — play, fast-forward, pause, step and rewind over a [`Tween`].
//!
//! A presentation sprite slides one tile per beat (a beat is 60 ticks) and flashes on the third.
//! Its tracks read a [`Playhead`], so the game replays them at any tempo: a presentation system
//! advances `at` by the [`Transport`]'s rate, and a step is a direct write. Nothing reaches the sim.
//! A dust burst and a flipbook [`Animation`] on the same playhead play, pause and rewind with it.
//! The headless `main` runs each transport control and prints where the unit is drawn
//! (`ludion::math::tween_sample`, the function `extract` draws with).
//!
//! ```text
//! cargo run -p ludion --example world_tween_playback
//! ```

use ludion::math::tween_sample;
use ludion::prelude::*;
use std::process::ExitCode;

// --- The game (copyable) -------------------------------------------------------------------------

/// Ticks per beat.
const BEAT: u64 = 60;

/// The tempo, in playhead ticks per sim tick: `0.0` pauses, a negative rate rewinds. A real game
/// writes it from a sim system that reads input.
pub struct Transport {
    pub rate: f64,
}

fn advance_playhead(world: &mut World, _: &SystemCtx) {
    let rate = world.resource::<Transport>().map_or(0.0, |t| t.rate);
    let ids: Vec<EntityId> = world.presentation_entities().collect();
    for id in ids {
        if let Ok(Some(playhead)) = world.get_mut::<Playhead>(id) {
            playhead.advance(rate, 1.0);
        }
    }
}

pub fn game() -> EngineBuilder {
    Engine::builder().presentation_system("advance_playhead", advance_playhead)
}

/// Spawns a camera, the playhead, and the unit that slides one tile in the first half of each beat.
fn spawn_unit(world: &mut World) {
    let camera = world.spawn();
    let eye = Transform {
        translation: [2.0, 0.0, 10.0],
        ..Transform::default()
    };
    world.insert(camera, eye).unwrap();
    world.insert(camera, Camera::default()).unwrap();

    let clock = world.spawn_presentation();
    world.insert(clock, Playhead::default()).unwrap();

    let track = |field, from: &[f32], to: &[f32], beat: u64, duration| TweenTrack {
        field,
        from: from.to_vec(),
        to: to.to_vec(),
        start: beat * BEAT,
        duration,
        ease: UiEase::OutQuad,
        repeat: UiTweenRepeat::Once,
    };
    let mut tracks: Vec<TweenTrack> = (0..4)
        .map(|beat| {
            let x = beat as f32;
            let (from, to) = ([x, 0.0, 0.0], [x + 1.0, 0.0, 0.0]);
            track(TweenField::Translation, &from, &to, beat, 0.5)
        })
        .collect();
    tracks.push(track(TweenField::Flash, &[1.0], &[0.0], 2, 0.25));

    let unit = world.spawn_presentation();
    world.insert(unit, Transform::default()).unwrap();
    world.insert(unit, Sprite::default()).unwrap();
    let clock = PlaybackClock::Playhead(clock);
    world.insert(unit, Tween { clock, tracks }).unwrap();

    // Effects name the same clock and are read at its position: a rewind draws the burst gathering
    // back in and the flipbook running backwards, and before `started` the burst draws nothing.
    let dust = ParticleEmitter {
        rate: 0.0,
        burst: 24,
        started: FrameIndex::new(2 * BEAT),
        clock,
        ..ParticleEmitter::default()
    };
    world.insert(unit, dust).unwrap();
    // On a sprite drawn from an atlas, `clip` names one of the atlas's flipbooks.
    let walk = Animation {
        clip: "walk".into(),
        clock,
        ..Animation::default()
    };
    world.insert(unit, walk).unwrap();
}

// --- Headless demo `main` ------------------------------------------------------------------------

/// Where the transport stands after one control.
pub struct Phase {
    pub control: &'static str,
    pub at: f64,
    pub translation: [f32; 3],
}

fn step(engine: &mut Engine, rate: f64, ticks: u64) {
    engine.world_mut().insert_resource(Transport { rate });
    engine
        .execute(Command::SimStep(command::SimStepParams {
            ticks,
            hash: false,
        }))
        .expect("the sim steps");
}

/// The first presentation entity carrying a `T`.
fn only<T: Component>(world: &World) -> EntityId {
    world
        .presentation_entities()
        .find(|&id| matches!(world.get::<T>(id), Ok(Some(_))))
        .expect("the scene carries it")
}

fn observe(engine: &Engine, control: &'static str) -> Phase {
    let world = engine.world();
    let at = world
        .get::<Playhead>(only::<Playhead>(world))
        .unwrap()
        .unwrap()
        .at;
    let tween = world.get::<Tween>(only::<Tween>(world)).unwrap().unwrap();
    let [x, y, z, _] = tween_sample(tween, TweenField::Translation, at, TickRate::DEFAULT)
        .expect("the unit has a translation track");
    Phase {
        control,
        at,
        translation: [x, y, z],
    }
}

/// Spawns the unit and runs every transport control once.
pub fn play(engine: &mut Engine) -> Vec<Phase> {
    spawn_unit(engine.world_mut());
    let mut phases = Vec::new();
    for (control, rate, ticks) in [
        ("play beat 1", 1.0, BEAT),
        ("play beat 2", 1.0, BEAT),
        ("fast-forward", 4.0, BEAT / 4),
        ("pause", 0.0, BEAT / 2),
    ] {
        step(engine, rate, ticks);
        phases.push(observe(engine, control));
    }

    let world = engine.world_mut();
    let clock = only::<Playhead>(world);
    let playhead = world.get_mut::<Playhead>(clock).unwrap().unwrap();
    playhead.at = ((playhead.at / BEAT as f64).floor() + 1.0) * BEAT as f64;
    phases.push(observe(engine, "step"));

    // Three beats back at double speed.
    step(engine, -2.0, 3 * BEAT / 2);
    phases.push(observe(engine, "rewind"));
    phases
}

fn main() -> ExitCode {
    let mut engine = match game().build() {
        Ok(engine) => engine,
        Err(diagnostic) => {
            eprintln!("{diagnostic}");
            return ExitCode::FAILURE;
        }
    };
    for phase in play(&mut engine) {
        println!(
            "{:<13} at {:5.1}  unit x {:.2}",
            phase.control, phase.at, phase.translation[0]
        );
    }
    ExitCode::SUCCESS
}
