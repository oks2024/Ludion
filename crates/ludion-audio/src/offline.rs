//! The offline sink: the live router and mixer driven on the caller's thread, with no device, no
//! thread and no clock. Decoding runs ahead of every sample, and the same messages give the same
//! bytes.

use std::path::PathBuf;
use std::time::Duration;

use crossbeam_channel::Sender;
use ludion_core::audio::AudioMessage;
use ludion_core::diagnostics::Diagnostic;

use crate::{
    CategoryGains, MIX_BLOCK_FRAMES, Mixer, Router, VoiceCaps, VoiceCommand, music, voice_limits,
};

/// The offline sink's output is always interleaved stereo.
const CHANNELS: u16 = 2;

/// Messages in, samples out: what a live sink would play, rendered on request.
///
/// A message pushed between two [`render`](OfflineSink::render) calls takes effect at the first
/// sample of the second. Splitting a render gives the same samples as one call, except while a
/// reverb room is changing size or around a bus pause: the mixer decides those once per block of at
/// most 1024 frames, and a call ends a block.
///
/// To follow an engine, wire its `set_audio_sender` and, after each tick, push all that arrived:
/// it sounds from the picture that shows that tick's result. Picture `n` starts at sample
/// `round(n × seconds_per_tick × sample_rate)`.
///
/// ```
/// use ludion_audio::{CategoryGains, OfflineSink, VoiceCaps};
///
/// let mut sink = OfflineSink::new(".", CategoryGains::default(), VoiceCaps::default(), 1.0 / 60.0, 48_000);
/// assert_eq!(sink.render(800), [0.0; 1600]);
/// assert!(sink.take_diagnostics().is_empty());
/// ```
pub struct OfflineSink {
    router: Router,
    mixer: Mixer,
    commands: Sender<VoiceCommand>,
    out: Vec<f32>,
}

impl OfflineSink {
    /// A sink reading sounds under `content_root`, mixing at `sample_rate` Hz. `seconds_per_tick`
    /// converts the fades a message gives in sim ticks.
    #[must_use]
    pub fn new(
        content_root: impl Into<PathBuf>,
        gains: CategoryGains,
        caps: VoiceCaps,
        seconds_per_tick: f64,
        sample_rate: u32,
    ) -> OfflineSink {
        let rate = sample_rate.max(1);
        let limits = voice_limits(caps);
        let total = limits.total;
        // Unbounded, and drained after every push: nothing is ever shed.
        let (commands, command_rx) = crossbeam_channel::unbounded();
        let (music_tx, music_rx) = music::rings();
        let mut router = Router::new(
            content_root.into(),
            rate,
            CHANNELS,
            seconds_per_tick,
            total,
            music_tx,
        );
        // A WAV is read once: no clock decides when to look at it again. A music track is opened
        // again at each play and loop.
        router.recheck = Duration::MAX;
        router.feed.never_recheck();
        let mixer = Mixer::new(command_rx, music_rx, CHANNELS, rate, gains, limits);
        OfflineSink {
            router,
            mixer,
            commands,
            out: Vec::new(),
        }
    }

    /// Takes one message, decoding what it names before returning.
    pub fn push(&mut self, message: AudioMessage) {
        // False only when the mixer's receiver is gone, and this sink owns it.
        let _ = self.router.step(Some(message), &self.commands);
        self.mixer.apply_commands();
    }

    /// The next `frames` frames, interleaved stereo.
    pub fn render(&mut self, frames: usize) -> &[f32] {
        self.out.clear();
        self.out.resize(frames * usize::from(CHANNELS), 0.0);
        self.mixer.apply_commands();
        self.mixer.admit_arriving();
        for block in self
            .out
            .chunks_mut(MIX_BLOCK_FRAMES * usize::from(CHANNELS))
        {
            // A track change leaves the ring full of the old track: it is emptied first, so the
            // refill has room and the new track sounds from its first sample.
            self.mixer.discard_stale_music();
            self.router.feed.refill();
            self.mixer.mix_block(block);
        }
        &self.out
    }

    /// The sounds and tracks that could not be played since the last call: `L1101`, `L1104` and
    /// `L5003` once per file, `L5006` once per set and message.
    pub fn take_diagnostics(&mut self) -> Vec<Diagnostic> {
        self.router.take_diagnostics()
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use ludion_core::audio::{AudioCategory, AudioEvent, Bus, LoopId, VoiceSpatial};

    use super::*;

    const RATE: u32 = 48_000;
    const TONE: &str = "tone-stereo-44k.ogg";
    const SWEEP: &str = "sweep-stereo-44k.ogg";
    const CHILD: &str = "LUDION_OFFLINE_CHILD_OUT";

    fn testdata() -> PathBuf {
        PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/testdata"))
    }

    /// A mono PCM16 WAV at 48 kHz.
    fn write_wav(path: &Path, samples: &[i16]) {
        let data: Vec<u8> = samples.iter().flat_map(|s| s.to_le_bytes()).collect();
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
        std::fs::write(path, out).unwrap();
    }

    /// A content root holding three ramps of different lengths and both tracks.
    fn root(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("ludion-offline-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        for (file, len) in [("a.wav", 97i16), ("b.wav", 131), ("c.wav", 173)] {
            let ramp: Vec<i16> = (0..len).map(|n| 1000 + n * 37).collect();
            write_wav(&dir.join(file), &ramp);
        }
        for track in [TONE, SWEEP] {
            std::fs::copy(testdata().join(track), dir.join(track)).unwrap();
        }
        dir
    }

    fn sink(root: &Path) -> OfflineSink {
        OfflineSink::new(
            root,
            CategoryGains::default(),
            VoiceCaps::default(),
            1.0 / 60.0,
            RATE,
        )
    }

    fn loop_sync(sound: &str, gain: f32) -> AudioMessage {
        AudioMessage::LoopSync {
            id: LoopId::Sound(sound.to_string()),
            sound: sound.to_string(),
            gain,
            pan: 0.0,
            category: AudioCategory::Ambient,
            spatial: VoiceSpatial::default(),
        }
    }

    fn one_shot(sound: &str) -> AudioMessage {
        AudioMessage::OneShot(AudioEvent::new(sound, 0.5))
    }

    fn music(track: &str) -> AudioMessage {
        AudioMessage::MusicPlay {
            track: track.to_string(),
            gain: 0.5,
            looping: true,
            fade_frames: 0,
        }
    }

    fn bits(samples: &[f32]) -> Vec<u8> {
        samples.iter().flat_map(|s| s.to_le_bytes()).collect()
    }

    /// Three loops, a one-shot, a duck and music.
    fn script(root: &Path) -> Vec<u8> {
        let mut sink = sink(root);
        for sound in ["a.wav", "b.wav", "c.wav"] {
            sink.push(loop_sync(sound, 0.2));
        }
        sink.push(music(TONE));
        let mut out = bits(sink.render(800));
        sink.push(one_shot("b.wav"));
        sink.push(AudioMessage::Duck {
            bus: Bus::Music,
            gain: 0.3,
            fade_frames: 6,
        });
        out.extend(bits(sink.render(8000)));
        assert!(sink.take_diagnostics().is_empty());
        out
    }

    #[test]
    fn the_same_messages_give_the_same_bytes() {
        let root = root("repeat");
        assert_eq!(script(&root), script(&root));
    }

    #[test]
    fn two_processes_give_the_same_bytes() {
        if let Some(path) = std::env::var_os(CHILD) {
            std::fs::write(path, script(&root("child"))).unwrap();
            return;
        }
        let root = root("parent");
        let run = |name: &str| {
            let path = root.join(name);
            let status = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "offline::tests::two_processes_give_the_same_bytes",
                    "--exact",
                ])
                .env(CHILD, &path)
                .status()
                .unwrap();
            assert!(status.success());
            std::fs::read(path).unwrap()
        };
        assert_eq!(run("first"), run("second"));
    }

    #[test]
    fn a_split_render_equals_one_render() {
        let root = root("split");
        let prepare = || {
            let mut sink = sink(&root);
            sink.push(loop_sync("a.wav", 0.3));
            sink.push(music(TONE));
            sink.push(one_shot("c.wav"));
            sink
        };
        let mut split = prepare();
        let mut halves = split.render(800).to_vec();
        halves.extend_from_slice(split.render(800));
        assert_eq!(halves, prepare().render(1600));
    }

    #[test]
    fn a_sound_pushed_at_a_sample_starts_there() {
        let root = root("start");
        let mut sink = sink(&root);
        assert!(sink.render(1234).iter().all(|&s| s == 0.0));
        sink.push(one_shot("a.wav"));
        let out = sink.render(10);
        assert!(out[0] != 0.0 && out[1] != 0.0, "{out:?}");
    }

    #[test]
    fn music_switched_mid_track_starts_on_time() {
        let root = root("switch");
        let mut switched = sink(&root);
        switched.push(music(TONE));
        switched.render(5000);
        switched.push(music(SWEEP));
        let got = switched.render(4096).to_vec();
        let mut fresh = sink(&root);
        fresh.push(music(SWEEP));
        assert_eq!(got, fresh.render(4096));
    }

    #[test]
    fn music_longer_than_the_ring_has_no_gap_in_one_render() {
        let root = root("long");
        let mut sink = sink(&root);
        sink.push(music(TONE));
        let out = sink.render(3 * RATE as usize);
        for (index, window) in out.chunks(960).enumerate() {
            assert!(window.iter().any(|&s| s != 0.0), "silent window {index}");
        }
    }

    #[test]
    fn more_messages_than_the_live_queue_holds_lose_none() {
        let root = root("flood");
        let mut sink = sink(&root);
        sink.push(loop_sync("a.wav", 0.5));
        for n in 0..3000 {
            sink.push(AudioMessage::BusGain {
                bus: Bus::Ambient,
                layer: ludion_core::audio::MixLayer::Game,
                gain: if n == 2999 { 0.0 } else { 1.0 },
                fade_frames: 0,
            });
        }
        // Past the 10 ms ramp the last message has muted the loop.
        assert!(sink.render(1000)[960..].iter().all(|&s| s == 0.0));
        sink.push(one_shot("b.wav"));
        assert!(sink.render(10)[0] != 0.0);
    }

    #[test]
    fn a_missing_file_gives_its_code_once() {
        let root = root("missing");
        let mut sink = sink(&root);
        sink.push(one_shot("none.wav"));
        sink.push(one_shot("none.wav"));
        sink.push(music("none.ogg"));
        let codes: Vec<String> = sink
            .take_diagnostics()
            .iter()
            .map(|d| d.code.as_str().to_string())
            .collect();
        assert_eq!(codes, ["L1101", "L5003"]);
        assert!(sink.take_diagnostics().is_empty());
    }
}
