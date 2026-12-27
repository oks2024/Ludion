//! The shared host lifecycle around the embedding core ([`crate::embed`]), which owns it: audio wiring,
//! `--paused`, the surface attach, `Server::bind`, the header block, the asset watcher and the one
//! graceful teardown.
//!
//! Every host — `ludion serve` (the CLI), [`ludion::run`](crate::run) (a game's own `main`),
//! [`launch`](crate::launch) — differs only in how it *builds* the engine and parses its options; from
//! there each starts an [`Embedded`](crate::embed::Embedded), so a shutdown-ordering fix lands in all of
//! them at once. This module holds what the core's callers share: [`host_scene`] (a built engine, for
//! `serve`), [`host_until_stopped`] (the headless wait), and the core's own pieces — the audio wiring,
//! [`announce`] and [`watch_project`]. Two cargo features shape what is compiled: `wire` (the listener
//! and `host_scene` itself) and `window` (the windowed shell in [`crate::present`]; without it
//! `--window` is refused up front).
//!
//! `--window` hands the core a surface the main thread created: the engine must take it before any
//! renderer exists, which the core does on its sim thread ahead of the bind.

#[cfg(feature = "wire")]
use std::io::Write;
#[cfg(feature = "wire")]
use std::path::Path;
use std::path::PathBuf;
#[cfg(any(feature = "wire", not(feature = "window"), test))]
use std::process::ExitCode;
use std::time::{Duration, Instant};

#[cfg(all(feature = "wire", not(feature = "window")))]
use ludion_core::codes::code;
use ludion_core::console;
#[cfg(all(feature = "wire", not(feature = "window")))]
use ludion_core::diagnostics::Diagnostic;
use ludion_engine::Engine;
#[cfg(any(feature = "wire", not(feature = "window"), test))]
use ludion_engine::live::StopReason;
#[cfg(feature = "wire")]
use ludion_server::Server;

#[cfg(any(feature = "wire", not(feature = "window"), test))]
use crate::embed::Embedded;
#[cfg(feature = "wire")]
use crate::embed::{Source, StartOptions};

/// The asset-watch debounce: long enough to coalesce an image editor's multi-write save into one
/// reload, short enough to feel immediate. Matches `ludion dev`'s `src/` watch.
#[cfg(feature = "wire")]
const ASSET_WATCH_DEBOUNCE: Duration = Duration::from_millis(300);

/// The host-specific presentation choices [`host_scene`] cannot derive from the engine itself — the
/// small set that legitimately differs between `ludion serve` and [`run`](crate::run). Everything
/// else (audio, bind, watch, window, teardown) is identical and owned by `host_scene`.
#[cfg(feature = "wire")]
pub struct HostOptions<'a> {
    /// The scene path, printed in the header (`scene: …`) and used for the `--window` title.
    pub scene: &'a Path,
    /// The armed recording's path, if any — drives only the header line
    /// (`recording: armed -> … | off`). The recording must already be armed on the engine by the
    /// caller (each host arms it its own way); this never arms it.
    pub record_path: Option<&'a Path>,
    /// Start the engine paused (`sim.pause`) before binding — a deterministic attach point.
    pub paused: bool,
    /// Open the game's own OS window and present the engine's rendered frames into it in process,
    /// instead of blocking headless. The listener still binds, so an agent, the CLI or the editor
    /// attaches exactly as it does to a headless host — the window is a second sink for the very
    /// frame they stream, not a client of it. Needs the crate's default `window` feature: a build
    /// without it refuses this (`L0018`) before binding.
    pub window: bool,
    /// Print the `schema hash: …` header line. `ludion serve` does (it is the attach point external
    /// clients read); [`run`](crate::run) does not.
    pub print_schema_hash: bool,
    /// The host's command line has a `--window` flag, so the headless banner may suggest it. Only
    /// [`run`](crate::run) and `ludion serve` parse one; a [`launch`](crate::launch) host has no argv.
    pub window_flag: bool,
}

/// Hosts a built `engine` over the wire protocol at `addr` and runs it until Ctrl-C, a wire
/// `engine.shutdown`, or (in `--window` mode) the window closing — then shuts down cleanly, flushing
/// any armed recording. The caller has already built the engine and done its own prep (recording arm,
/// quality, render size); the [embedding core](crate::embed) owns everything from `--paused` on.
///
/// On success it prints exactly one machine-parseable line first — `listening on ws://<addr>`,
/// flushed immediately, so a test or agent can read the bound address when `addr` asked for an
/// OS-chosen port (`:0`) — then a short human-readable block whose exact lines
/// [`HostOptions`] selects.
///
/// Without `--window`, it blocks until Ctrl-C or a wire `engine.shutdown` and returns
/// [`ExitCode::SUCCESS`]. With `--window`, it hands the lifecycle to `crate::present::host_windowed`,
/// which opens the game's **own** window on **this thread** (a winit requirement — the ultimate caller
/// must therefore be `main`, not a spawned thread), gives the core that window's surface, and blocks
/// there while every rendered frame is blitted straight into the window: no encode, no decode, no
/// client in between. The listener still binds, so agents and the editor attach as they always did;
/// the out-of-process viewer remains only for `ludion dev --window`, whose window must outlive its
/// child process. Closing the window, Ctrl-C, or a wire `engine.shutdown` all end it the same way.
/// If `--window` was asked for but the window or its GPU surface fails (headless session, no
/// adapter), the diagnostic is printed to stderr and a non-zero code returned.
///
/// A failed `--paused` (`sim.pause`), a failed `Server::bind`, or `--window` in a build without the
/// `window` feature (`L0018`) prints a diagnostic to stderr and returns a non-zero code; nothing is
/// printed on stdout in that case.
#[cfg(feature = "wire")]
pub fn host_scene(engine: Engine, addr: &str, opts: HostOptions) -> ExitCode {
    // Refused before anything binds or plays: a windowless build cannot honour the request, and
    // falling back to headless would host something nobody asked for.
    #[cfg(not(feature = "window"))]
    if opts.window {
        console::error_line(window_feature_off());
        return ExitCode::FAILURE;
    }

    let source = Source::Built {
        engine,
        scene: opts.scene.to_path_buf(),
        record_path: opts.record_path.map(Path::to_path_buf),
    };
    let options = StartOptions {
        paused: opts.paused,
        listen: Some(addr.to_string()),
        print_schema_hash: opts.print_schema_hash,
        window_flag: opts.window_flag,
        ..StartOptions::default()
    };

    #[cfg(feature = "window")]
    if opts.window {
        return crate::present::host_windowed(source, options, crate::present::WindowRole::Dev);
    }

    match Embedded::start_from(source, None, options) {
        Ok(embedded) => host_until_stopped(embedded, crossbeam_channel::never()),
        Err(diagnostic) => {
            console::error_line(diagnostic);
            ExitCode::FAILURE
        }
    }
}

/// Blocks until Ctrl-C (or a Windows console control event; SIGTERM or SIGHUP elsewhere) or the host
/// ending on its own — a failed boot, a wire or in-process `engine.shutdown` — then stops it and
/// returns its exit code. The one wait every headless shell shares; it installs the process's Ctrl-C
/// handler, so a host calls it at most once. A `supervisor` message ([`stdin_closed`], or a channel
/// that never fires) stops it the same way. A fatal render fault (a lost or stalled GPU, a dead
/// surface), which the engine has printed, stops it with a failure exit code.
#[cfg(any(feature = "wire", not(feature = "window"), test))]
pub(crate) fn host_until_stopped(
    embedded: Embedded,
    supervisor: crossbeam_channel::Receiver<()>,
) -> ExitCode {
    host_until(embedded, ctrl_c_stop(), supervisor)
}

/// [`host_until_stopped`] with the Ctrl-C wait injected, so a test can host without installing the
/// process's one handler.
#[cfg(any(feature = "wire", not(feature = "window"), test))]
pub(crate) fn host_until(
    embedded: Embedded,
    ctrl_c: crossbeam_channel::Receiver<()>,
    supervisor: crossbeam_channel::Receiver<()>,
) -> ExitCode {
    let ended = embedded.ended();
    let render_fault = embedded.render_fault();
    let reason = crossbeam_channel::select! {
        recv(ctrl_c) -> _ => Some(StopReason::Person),
        recv(ended) -> _ => None,
        recv(supervisor) -> _ => Some(StopReason::Other),
        // `Err` means the engine dropped its sender: the host is ending, like `ended`.
        recv(render_fault) -> fault => fault.is_ok().then_some(StopReason::LostDevice),
    };
    if let Some(reason) = reason {
        embedded.request_stop(reason);
    }
    let code = embedded.stop();
    if reason == Some(StopReason::LostDevice) {
        ExitCode::FAILURE
    } else {
        code
    }
}

/// Fires once the process's stdin reaches EOF — the supervising process holding the write end died
/// or dropped it. The `--supervised` host waits on this so a child never outlives `ludion dev`,
/// however dev ends: the OS closes the pipe on every death.
#[cfg(feature = "wire")]
pub(crate) fn stdin_closed() -> crossbeam_channel::Receiver<()> {
    let (tx, rx) = crossbeam_channel::bounded::<()>(1);
    std::thread::spawn(move || {
        let _ = std::io::copy(&mut std::io::stdin().lock(), &mut std::io::sink());
        let _ = tx.try_send(());
    });
    rx
}

/// Prints the bound host's header, the moment after `Server::bind` succeeds — the one place either
/// shell writes it, so a human sees the same block whether or not a window opened.
///
/// The first line is the only machine-parseable one and is flushed on its own: `listening on
/// ws://<addr>`, which a test or agent parses to learn the port when `addr` asked for an OS-chosen
/// one (`:0`). The rest is the human block [`HostOptions`] selects.
#[cfg(feature = "wire")]
pub(crate) fn announce(server: &Server, opts: &HostOptions<'_>) {
    console::output_line(format_args!("listening on {}", server.url()));
    let _ = std::io::stdout().flush();

    console::output_line(format_args!(
        "engine version: {}",
        ludion_engine::ENGINE_VERSION
    ));
    if opts.print_schema_hash {
        console::output_line(format_args!(
            "schema hash: {}",
            ludion_protocol::schema::schema_hash()
        ));
    }
    console::output_line(format_args!("scene: {}", opts.scene.display()));
    console::output_line(format_args!(
        "recording: {}",
        match opts.record_path {
            Some(path) => format!("armed -> {}", path.display()),
            None => "off".to_string(),
        }
    ));
    if opts.window {
        console::output_line("close the window or press Ctrl-C to stop");
    } else if opts.window_flag && cfg!(feature = "window") {
        console::output_line("headless — pass --window to open a window; press Ctrl-C to stop");
    } else {
        console::output_line("press Ctrl-C to stop");
    }
    let _ = std::io::stdout().flush();
}

/// Watches the project root for asset edits, forwarding each into the one intake queue as an
/// `asset.reload` — so a texture edited on disk reloads live, even while the engine is paused.
///
/// A watcher that fails to start degrades to explicit `asset.reload` commands with a warning, never
/// a dead host. The returned guard must stay in scope for as long as the server, and be dropped before
/// its shutdown: its drop stops the watch and joins the forwarder.
#[cfg(feature = "wire")]
pub(crate) fn watch_project(server: &Server, root: &Path) -> Option<ludion_server::AssetWatch> {
    match server.watch_assets(root, ASSET_WATCH_DEBOUNCE) {
        Ok(watch) => Some(watch),
        Err(diagnostic) => {
            console::error_line(diagnostic.append_help(
                "asset hot-reload is disabled for this run; `asset.reload` still works",
            ));
            None
        }
    }
}

/// The refusal a windowless build gives `--window`: the windowed shell is compiled out with the
/// `window` feature, so the flag cannot be honoured and the host does not start.
#[cfg(all(feature = "wire", not(feature = "window")))]
pub(crate) fn window_feature_off() -> Diagnostic {
    Diagnostic::new(
        code::WINDOW_FEATURE_OFF,
        "this build has no native window: `--window` needs the `window` cargo feature, which is off",
    )
    .with_help(
        "build the game with the `ludion` crate's default features (`window` is on by default), or \
         host without `--window` and attach a viewer to the listener instead",
    )
}

/// Installs the process's one Ctrl-C handler. `ctrlc` allows one handler per process, so every shell
/// — each facade host and `ludion dev` — installs exactly one, through here. It takes Ctrl-C, and on
/// macOS and Linux SIGTERM and SIGHUP too (a closed terminal), even under `nohup`; it cannot tell
/// them apart. The first `try_send`s a stop request to every target. One that comes
/// [`SECOND_PRESS_AFTER`] the first or later exits the process (status 130) after at most
/// [`SECOND_PRESS_MESSAGE_WAIT`], so a host that will not stop never needs a kill from outside; a
/// held Ctrl-C does that too. An earlier one is ignored.
///
/// # Panics
///
/// When a handler is already installed.
pub fn ctrl_c_fan_out(targets: Vec<crossbeam_channel::Sender<()>>) {
    let mut first = None;
    ctrlc::set_handler(move || {
        // A host's wall clock: the sim never sees it.
        #[allow(clippy::disallowed_methods)]
        let now = Instant::now();
        let is_first = first.is_none();
        if second_press(&mut first, now) {
            // From a thread of its own: stderr may be a full pipe nobody reads.
            let (said, printed) = crossbeam_channel::bounded::<()>(1);
            std::thread::spawn(move || {
                console::error_line(
                    "asked to stop again: exiting without waiting for the host to stop",
                );
                let _ = said.send(());
            });
            let _ = printed.recv_timeout(SECOND_PRESS_MESSAGE_WAIT);
            std::process::exit(130);
        }
        // An ignored signal sends nothing.
        if is_first {
            for target in &targets {
                let _ = target.try_send(());
            }
        }
    })
    .expect("installing the Ctrl-C handler");
}

/// How long a second Ctrl-C waits for its message before exiting without it.
const SECOND_PRESS_MESSAGE_WAIT: Duration = Duration::from_millis(100);

/// The stop channel every facade shell waits on: a capacity-1 receiver [`ctrl_c_fan_out`] signals.
pub(crate) fn ctrl_c_stop() -> crossbeam_channel::Receiver<()> {
    let (tx, rx) = crossbeam_channel::bounded::<()>(1);
    ctrl_c_fan_out(vec![tx]);
    rx
}

/// Closing a terminal can send two signals at once; only a later one is a person who insists.
const SECOND_PRESS_AFTER: Duration = Duration::from_millis(500);

/// Records a stop signal at `now`; `true` when it comes long enough after the first.
fn second_press(first: &mut Option<Instant>, now: Instant) -> bool {
    now.duration_since(*first.get_or_insert(now)) >= SECOND_PRESS_AFTER
}

/// How long a stopping host waits for its audio session to end. Well inside `SIM_STOP_GRACE`,
/// which also bounds the boot thread that waits.
pub(crate) const AUDIO_STOP_GRACE: Duration = Duration::from_secs(2);

/// Slack past a host's own bounded teardown, so its `L4022` report (with the real activity) wins
/// over a caller that waits for it.
#[cfg(any(feature = "wire", feature = "window"))]
pub(crate) const STOP_MARGIN: Duration = Duration::from_secs(2);

/// The longest a running listener host is waited for once asked to stop: the server's shutdown, then
/// the audio session's end.
#[cfg(feature = "wire")]
pub(crate) const LISTENER_STOP_LIMIT: Duration = ludion_server::TEARDOWN_BOUND
    .saturating_add(AUDIO_STOP_GRACE)
    .saturating_add(STOP_MARGIN);

/// Wires `engine`'s audio-event sender to a playback sink rooted at `project_root` and returns the
/// sink. Its session ends by itself once the engine's sender is gone; a stopping host waits for that
/// (bounded by [`AUDIO_STOP_GRACE`]) before the process can exit.
///
/// The engine emits `AudioEvent`s on the channel's sending half; the sink resolves and plays them
/// under the content root, mixed down through the game's authored bus balance
/// (`EngineBuilder::category_gains`, carried on the engine) — so every host honours it without a
/// knob of its own. A device-less machine makes the sink silent, never a failure — CI serving stays
/// green. The channel is unbounded on purpose: the change-only protocol never resends a stop or a
/// sync, so a full channel would drop one for good, and the sink drains it in every state. The engine
/// never depends on the sink — a host is the one place they meet, and both hosts
/// meet them here so their wiring cannot drift. `caps` bounds the sink's voices ([`voice_caps`]).
pub(crate) fn wire_audio(
    engine: &mut Engine,
    project_root: PathBuf,
    caps: ludion_audio::VoiceCaps,
) -> ludion_audio::AudioSink {
    let gains = engine.category_gains();
    let (audio_tx, audio_rx) = crossbeam_channel::unbounded();
    engine.set_audio_sender(audio_tx);
    ludion_audio::AudioSink::spawn(
        audio_rx,
        project_root,
        gains,
        caps,
        engine.seconds_per_tick(),
    )
}

/// The voice caps a game at `scene_dir` plays under: the `[audio]` table of the nearest `ludion.toml`
/// at or above the scene's directory, the engine defaults when there is none. Every host boots from
/// a scene directory, which is the one anchor they share (a launch's content root is not a project
/// root).
///
/// # Errors
/// `L0023`/`L5004` when that manifest does not load: the game refuses to boot on a bad manifest.
pub(crate) fn voice_caps(
    scene_dir: &std::path::Path,
) -> Result<ludion_audio::VoiceCaps, ludion_core::diagnostics::Diagnostic> {
    match ludion_engine::manifest::find(scene_dir) {
        Some(project) => ludion_engine::manifest::load(&project)?.voice_caps(),
        None => Ok(ludion_audio::VoiceCaps::default()),
    }
}

/// The builder's default scene against the manifest at the content root, which `ludion export` and
/// the editor read instead. That exact directory, never a walk: an ancestor's manifest governs some
/// other project. No hint or no manifest there has nothing to compare.
///
/// # Errors
/// `L0038` when the two name different files; `L0023` when the manifest does not load.
pub(crate) fn check_default_scene(
    hint: Option<&std::path::Path>,
    content: &std::path::Path,
) -> Result<(), ludion_core::diagnostics::Diagnostic> {
    let Some(hint) = hint else { return Ok(()) };
    if !content.join("ludion.toml").is_file() {
        return Ok(());
    }
    let manifest = ludion_engine::manifest::load(content)?;
    let builder = ludion_core::paths::normalize(&hint.to_string_lossy());
    let declared = manifest.default_scene.to_string_lossy();
    if builder == declared {
        return Ok(());
    }
    Err(ludion_core::diagnostics::Diagnostic::new(
        ludion_core::codes::code::DEFAULT_SCENE_MISMATCH,
        format!(
            "the builder's default scene `{builder}` differs from `default_scene = \"{declared}\"` \
             in `{}`",
            content.join("ludion.toml").display()
        ),
    )
    .with_help(
        "make `.default_scene(...)` in `game()` and `default_scene` in `ludion.toml` name the same \
         file"
            .to_string(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What each of a run of signals is told, `at` milliseconds after the first of the run.
    #[allow(clippy::disallowed_methods)]
    fn pressed_at(at: &[u64]) -> Vec<bool> {
        let start = Instant::now();
        let mut first = None;
        at.iter()
            .map(|&ms| second_press(&mut first, start + Duration::from_millis(ms)))
            .collect()
    }

    #[test]
    fn only_a_later_ctrl_c_press_is_a_second() {
        assert_eq!(
            pressed_at(&[0, 20, 499, 500, 900]),
            [false, false, false, true, true]
        );
    }

    /// An ignored signal does not restart the wait: a third one gets out.
    #[test]
    fn a_third_press_counts_from_the_first() {
        assert_eq!(pressed_at(&[0, 300, 600]), [false, false, true]);
    }

    /// A held Ctrl-C repeats every few tens of milliseconds: the first stop has its half second,
    /// then the key ends the process.
    #[test]
    fn a_held_key_is_a_second_press_after_half_a_second() {
        for every in [30, 40, 50] {
            let at: Vec<u64> = (0..)
                .map(|i| i * every)
                .take_while(|&ms| ms < 700)
                .collect();
            let told = pressed_at(&at);
            let out = told.iter().position(|&second| second).expect("it gets out");
            assert_eq!(out as u64, 500_u64.div_ceil(every), "every {every} ms");
        }
    }

    fn project(name: &str, manifest: Option<&str>) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("ludion-host-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("scenes")).unwrap();
        if let Some(text) = manifest {
            std::fs::write(dir.join("ludion.toml"), text).unwrap();
        }
        dir
    }

    const HEAD: &str = "name = \"g\"
default_scene = \"scenes/main.yaml\"
";

    #[test]
    fn the_voice_caps_come_from_the_manifest_above_the_scene() {
        let dir = project(
            "caps",
            Some(&format!(
                "{HEAD}[audio]
voices_per_sound = 6
voices_total = 96
"
            )),
        );
        let caps = voice_caps(&dir.join("scenes")).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(
            caps,
            ludion_audio::VoiceCaps {
                per_sound: 6,
                total: 96
            }
        );
    }

    #[test]
    fn a_bad_audio_table_refuses_the_boot() {
        let dir = project(
            "bad",
            Some(&format!(
                "{HEAD}[audio]
voices_total = 0
"
            )),
        );
        let err = voice_caps(&dir.join("scenes")).unwrap_err();
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(err.code.as_str(), "L5004");
    }

    #[test]
    fn no_manifest_means_the_default_caps() {
        let dir = project("none", None);
        let caps = voice_caps(&dir.join("scenes")).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(caps, ludion_audio::VoiceCaps::default());
    }

    fn gate(
        name: &str,
        manifest: Option<&str>,
        hint: Option<&str>,
    ) -> Result<(), ludion_core::diagnostics::Diagnostic> {
        let dir = project(name, manifest);
        let result = check_default_scene(hint.map(std::path::Path::new), &dir);
        let _ = std::fs::remove_dir_all(&dir);
        result
    }

    #[test]
    fn a_default_scene_equal_to_the_manifests_passes() {
        assert!(gate("eq", Some(HEAD), Some("scenes/main.yaml")).is_ok());
        assert!(gate("dot", Some(HEAD), Some("./scenes/main.yaml")).is_ok());
    }

    #[test]
    fn a_different_default_scene_is_refused_naming_both() {
        let err = gate("diff", Some(HEAD), Some("scenes/other.yaml")).unwrap_err();
        assert_eq!(err.code.as_str(), "L0038");
        assert!(err.message.contains("scenes/other.yaml"), "{}", err.message);
        assert!(err.message.contains("scenes/main.yaml"), "{}", err.message);
    }

    #[test]
    fn nothing_to_compare_passes() {
        assert!(gate("nohint", Some(HEAD), None).is_ok());
        assert!(gate("noman", None, Some("scenes/main.yaml")).is_ok());
    }

    #[test]
    fn a_manifest_in_a_parent_of_the_content_root_does_not_govern() {
        let parent = project("parent", Some(HEAD));
        let content = parent.join("inner");
        std::fs::create_dir_all(&content).unwrap();
        let result = check_default_scene(Some(std::path::Path::new("scenes/other.yaml")), &content);
        let _ = std::fs::remove_dir_all(&parent);
        assert!(result.is_ok());
    }

    #[test]
    fn a_malformed_manifest_at_the_root_is_l0023() {
        let err = gate("bad-manifest", Some("not = ["), Some("scenes/main.yaml")).unwrap_err();
        assert_eq!(err.code.as_str(), "L0023");
    }
}
