//! Sound without a device: run a game headless and mix what it asks to sound into samples, one tick
//! at a time, with `OfflineSink`.
//!
//! ```text
//! cargo run -p ludion --example sound_file
//! ```

use ludion::prelude::*;
use ludion::{OfflineSink, VoiceCaps, crossbeam_channel};
use std::path::Path;
use std::process::ExitCode;

const RATE: u32 = 48_000;

// --- The game ------------------------------------------------------------------------------------

/// One blip on the third tick.
fn blip(world: &mut World, ctx: &SystemCtx) {
    if ctx.frame.as_u64() == 2
        && let Some(queue) = world.resource_mut::<AudioQueue>()
    {
        queue.play("blip.wav", 0.8);
    }
}

// --- The mix (copyable) --------------------------------------------------------------------------

/// Ticks `engine` and returns the interleaved stereo samples of pictures `0..=ticks`.
fn mix(engine: &mut Engine, content_root: &Path, ticks: u64) -> Vec<f32> {
    let spt = engine.seconds_per_tick();
    let mut sink = OfflineSink::new(
        content_root,
        engine.category_gains(),
        VoiceCaps::default(),
        spt,
        RATE,
    );
    // Everything the engine asks to sound, the player's saved volumes included.
    let (sender, sent) = crossbeam_channel::unbounded();
    engine.set_audio_sender(sender);
    // Rounding the cumulative time, so no error accumulates.
    let at = |picture: u64| (picture as f64 * spt * f64::from(RATE)).round() as usize;
    sent.try_iter().for_each(|message| sink.push(message));
    let mut out = sink.render(at(1)).to_vec();
    for tick in 0..ticks {
        engine.advance_live();
        // What the tick asked for sounds from the picture that shows its result.
        sent.try_iter().for_each(|message| sink.push(message));
        out.extend_from_slice(sink.render(at(tick + 2) - at(tick + 1)));
    }
    out
}

// --- The run -------------------------------------------------------------------------------------

/// A 10 ms square wave, written here so the example needs no asset.
fn blip_wav() -> Vec<u8> {
    let data: Vec<u8> = (0..480)
        .flat_map(|n| if n % 48 < 24 { 8000i16 } else { -8000 }.to_le_bytes())
        .collect();
    let mut out = b"RIFF".to_vec();
    out.extend_from_slice(&(36 + data.len() as u32).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&[1, 0, 1, 0]);
    out.extend_from_slice(&RATE.to_le_bytes());
    out.extend_from_slice(&(RATE * 2).to_le_bytes());
    out.extend_from_slice(&[2, 0, 16, 0]);
    out.extend_from_slice(b"data");
    out.extend_from_slice(&(data.len() as u32).to_le_bytes());
    out.extend_from_slice(&data);
    out
}

fn main() -> ExitCode {
    let root = std::env::temp_dir().join(format!("ludion-sound-file-{}", std::process::id()));
    if let Err(error) = std::fs::create_dir_all(&root)
        .and_then(|()| std::fs::write(root.join("blip.wav"), blip_wav()))
    {
        eprintln!("could not write the sound: {error}");
        return ExitCode::FAILURE;
    }
    let mut engine = match Engine::builder().system("blip", blip).build() {
        Ok(engine) => engine,
        Err(error) => {
            eprintln!("could not build the engine: {error}");
            return ExitCode::FAILURE;
        }
    };
    let out = mix(&mut engine, &root, 10);
    let first = out.iter().position(|&s| s != 0.0);
    println!(
        "{} frames, the blip starts at frame {:?}",
        out.len() / 2,
        first.map(|i| i / 2)
    );
    let _ = std::fs::remove_dir_all(&root);
    ExitCode::SUCCESS
}
