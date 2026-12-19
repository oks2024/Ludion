//! Loop rate: a machine spinning up — one loop whose playback rate climbs with its speed, the
//! copyable pattern for `AudioQueue::loop_set_rate`.
//!
//! Run it headless (no WAV needed: the audio log is the output, one line per entry):
//!
//! ```text
//! cargo run -p ludion --example loop_rate
//! ```

use ludion::prelude::*;
use std::process::ExitCode;

const MOTOR: &str = "sounds/motor.wav";

// --- The game (copyable) -------------------------------------------------------------------------

/// How fast the machine turns, `0.0` at rest.
#[derive(Default)]
struct Spin(f32);

/// Keeps the motor loop running and re-rates it from the speed: both are resent every tick.
fn spin_up(world: &mut World, _ctx: &SystemCtx) {
    let spin = world.resource::<Spin>().map_or(0.0, |spin| spin.0) + 0.1;
    world.insert_resource(Spin(spin));
    if let Some(queue) = world.resource_mut::<AudioQueue>() {
        queue.loop_start(MOTOR, 0.6);
        queue.loop_set_rate(MOTOR, 0.5 + spin);
    }
}

// --- The run -------------------------------------------------------------------------------------

fn main() -> ExitCode {
    let mut engine = match Engine::builder().system("spin_up", spin_up).build() {
        Ok(engine) => engine,
        Err(error) => {
            eprintln!("could not build the engine: {error}");
            return ExitCode::FAILURE;
        }
    };
    for _ in 0..10 {
        engine.advance_live();
    }
    for entry in engine.audio_log() {
        if let AudioMessage::LoopRate { rate, .. } = entry.message {
            println!("frame {}: rate {rate:.2}", entry.frame.as_u64());
        }
    }
    ExitCode::SUCCESS
}
