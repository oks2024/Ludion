//! The embedding core: one lifecycle for every host that is not `main` parsing argv.
//!
//! A native shell (an iOS app, a test, [`launch`](crate::launch)) starts the engine with
//! [`Embedded::start`], feeds it input, tells it about size and suspension, and stops it. `start`
//! does only cheap work on the caller's thread and returns at once; the scene load, the renderer and
//! the sim loop run on a spawned thread, so a shell never blocks its UI on a boot. Commands issued
//! before the boot finishes queue in order and run when it does.
//!
//! The core hosts headless when it has no [`Surface`], and presents each rendered frame into the
//! surface when it has one ([`Engine::attach_surface`](ludion_engine::Engine::attach_surface)). With
//! the `wire` feature and [`StartOptions::listen`] it also binds the wire listener, so an agent
//! attaches exactly as it does to `run --window`. [`launch`](crate::launch) is this core with no
//! surface; [`run`](crate::run) and [`host_scene`](crate::host_scene) (so `ludion serve`) host
//! through it too, windowed or not, and the desktop window is its winit client
//! (`present.rs`). The C ABI a native shell links against is [`ffi`](crate::ffi).

use std::fs::File;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, Sender};
use ludion_core::codes::code;
use ludion_core::console;
use ludion_core::diagnostics::Diagnostic;
use ludion_core::letterbox::HostRect;
use ludion_engine::CursorGrab;
use ludion_engine::Engine;
use ludion_engine::live::{
    SIM_STOP_GRACE, ShutdownReceiver, ShutdownSignal, StampedCommand, StopReason, run_live,
    sim_thread_stuck,
};
use ludion_engine::{EngineBuilder, PresentSize, QualitySetting};
use ludion_protocol::command::{InputInjectParams, RenderSizeParams};
use ludion_protocol::{Command, ResponseBody};
use ludion_sim::InputEvent;

use crate::LaunchRoots;
use crate::host;
use crate::touch::{TouchControl, TouchLayout, TouchMapper, TouchPhase};

/// A GPU surface the engine presents into: the caller creates it (a native view must be touched on
/// its own thread), the core attaches it on the boot thread before any renderer exists.
pub struct Surface {
    /// The instance the surface was created from; the renderer is built on the adapter it picks.
    pub instance: wgpu::Instance,
    /// The surface itself.
    pub surface: wgpu::Surface<'static>,
    /// The surface's initial size in physical pixels.
    pub width: u32,
    /// The surface's initial size in physical pixels.
    pub height: u32,
    /// The window host's raw mouse total, for [`late_latch`](ludion_engine::EngineBuilder::late_latch);
    /// `None` for a host with no mouse.
    pub look_motion: Option<Arc<ludion_engine::LookMotion>>,
}

/// The host switches [`Embedded::start`] takes beside the builder and the roots. Everything else a
/// packaged host would configure arrives from the environment, as it does for [`run`](crate::run).
#[derive(Default)]
pub struct StartOptions {
    /// Start the engine paused (`sim.pause`) before it attaches a surface or binds a listener.
    pub paused: bool,
    /// Arm a replay recording to this path before the first tick.
    pub record: Option<PathBuf>,
    /// Boot from this snapshot file instead of loading the scene; the scene loads only when the
    /// restore fails. A recording cannot arm on a restored world (`L3047`), so this and `record`
    /// together are refused. Honored for a game source only.
    pub restore: Option<PathBuf>,
    /// The scene-session sidecar `ludion dev` names: `engine.snapshot` writes it, and a `restore`
    /// boot adopts it when its frame matches. Honored for a game source only.
    pub dev_session: Option<PathBuf>,
    /// The host's `--fullscreen` flag: a window host opens borderless fullscreen. Ignored with no
    /// window.
    pub fullscreen: bool,
    /// Bind the wire listener on this `host:port`. `None` hosts with no listener, even in a wire
    /// build.
    #[cfg(feature = "wire")]
    pub listen: Option<String>,
    /// The scene to host, relative to `roots.content`, in place of the builder's default scene.
    pub scene: Option<PathBuf>,
    /// The sim worker count, in place of `LUDION_THREADS`.
    pub threads: Option<usize>,
    /// The render quality (`PRESET|FILE`), in place of `LUDION_QUALITY`.
    pub quality: Option<String>,
    /// Where imported mesh maps are read from; a host that names none gets
    /// [`Cooked`](ludion_engine::TextureSource::Cooked), which falls back to the PNG per map.
    pub textures: Option<ludion_engine::TextureSource>,
    /// Where reflection-probe cubes are read from; a host that names none gets
    /// [`Store`](ludion_engine::ProbeSource::Store), which captures on a miss.
    pub probes: Option<ludion_engine::ProbeSource>,
    /// The quality a packaged build ships with, used when neither `quality` nor `LUDION_QUALITY`
    /// chooses one — so whoever launches the build can still override it.
    pub packaged_quality: Option<String>,
    /// Draw `slab` clouds flat unless the quality is named
    /// ([`Engine::default_to_flat_clouds`](ludion_engine::Engine::default_to_flat_clouds)).
    pub flat_clouds: bool,
    /// Draw the physical sky as the computed gradient unless the quality is named
    /// ([`Engine::default_to_gradient_sky`](ludion_engine::Engine::default_to_gradient_sky)).
    pub gradient_sky: bool,
    /// The host's anti-aliasing mode, in place of the builder default. A game's runtime request still
    /// beats it.
    pub anti_aliasing: Option<ludion_engine::AntiAliasing>,
    /// The render extent (`WxH`), in place of `LUDION_RENDER_SIZE`.
    pub render_size: Option<String>,
    /// Honor an `asset.reload` on a renderer `.wgsl` by recreating its pipeline live.
    pub dev_shaders: bool,
    /// Print the `schema hash: …` header line beside the listener's address.
    #[cfg(feature = "wire")]
    pub print_schema_hash: bool,
    /// The host's command line has a `--window` flag: the headless banner suggests it.
    #[cfg(feature = "wire")]
    pub window_flag: bool,
    /// The host's safe area inside the surface, in physical pixels: the present fits the frame into
    /// it, and unless `render_size` or `LUDION_RENDER_SIZE` names an extent the render extent follows
    /// its aspect ([`safe_render_extent`]). `None` is the whole surface and no derived extent.
    pub safe_rect: Option<HostRect>,
    /// The render extent follows the surface's physical size ([`window_render_extent`]) unless an
    /// extent is named; a desktop window host sets it. Ignored when `safe_rect` is given, and ignored
    /// when `record` is set (a recording keeps the default extent, letterboxed).
    pub follow_surface: bool,
    /// The surface's initial size in physical pixels when the host has no [`Surface`] to carry it;
    /// ignored when a surface is given.
    pub size: Option<(u32, u32)>,
    /// Points a test holds the boot at.
    #[cfg(test)]
    pub(crate) hooks: BootHooks,
    /// The process argv. When it names one of [`run`](crate::run)'s modes that are not hosting
    /// (`--replay-verify`, `--check-scene`, …), the boot thread runs that mode against the roots in
    /// place of hosting and prints its verdict; anything else is ignored and the engine hosts. Argv
    /// selects modes only — the host's shape stays the fields above. Honored for a game source only.
    #[cfg(feature = "wire")]
    pub argv: Option<Vec<String>>,
}

/// Where a test stops the boot thread to order it against its own stop.
#[cfg(test)]
#[derive(Default)]
pub(crate) struct BootHooks {
    /// Runs past the boot's look for an early stop, before either host shape starts its sim.
    pub(crate) before_sim: Option<Box<dyn FnOnce() + Send>>,
    /// Runs once the listener is bound, before its thread looks for a stop; the receiver
    /// disconnects when the engine is gone.
    #[cfg(feature = "wire")]
    pub(crate) after_bind: Option<Box<dyn FnOnce(Receiver<()>) + Send>>,
}

impl StartOptions {
    /// The mesh-map source a hosted engine runs with: the named one, else `Cooked`.
    pub(crate) fn live_textures(&self) -> ludion_engine::TextureSource {
        self.textures
            .unwrap_or(ludion_engine::TextureSource::Cooked)
    }

    /// The probe source a hosted engine runs with: the named one, else `Store`.
    pub(crate) fn live_probes(&self) -> ludion_engine::ProbeSource {
        self.probes.unwrap_or(ludion_engine::ProbeSource::Store)
    }
}

/// The render extent a host's safe area asks for: 720 high at the safe area's aspect, never narrower
/// than 16:9 and never wider than the widest extent a host may ask for. A zero dimension gives 16:9.
/// The extent is host state, never hashed.
pub fn safe_render_extent(safe_w: u32, safe_h: u32) -> (u32, u32) {
    const HEIGHT: u32 = 720;
    if safe_w == 0 || safe_h == 0 {
        return (1280, HEIGHT);
    }
    follow_extent(safe_w, safe_h, HEIGHT)
}

/// The render extent a desktop window asks for: the window's own height (at most
/// [`MAX_RENDER_HEIGHT`](ludion_engine::MAX_RENDER_HEIGHT)) at the window's aspect, never narrower
/// than 16:9 and never wider than the widest extent a host may ask for. A window of another aspect
/// than the extent is letterboxed by the blit: a taller-than-16:9 window gets bars above and below,
/// and so does one clamped by either cap. `None` for a zero dimension (a minimized window), which
/// leaves the extent alone. The extent is host state, never hashed.
pub fn window_render_extent(w: u32, h: u32) -> Option<(u32, u32)> {
    if w == 0 || h == 0 {
        return None;
    }
    Some(follow_extent(w, h, h.min(ludion_engine::MAX_RENDER_HEIGHT)))
}

/// `height` high at the aspect `w`:`h`, its width clamped to `[16:9, MAX_RENDER_WIDTH]`. The caller
/// guarantees non-zero arguments.
fn follow_extent(w: u32, h: u32, height: u32) -> (u32, u32) {
    // Rounded to nearest, in integers: the product fits u64 for any u32 pair.
    let scaled = |num: u32, den: u32| {
        let width = (u64::from(height) * u64::from(num) + u64::from(den) / 2) / u64::from(den);
        u32::try_from(width).unwrap_or(u32::MAX)
    };
    let floor = scaled(16, 9);
    (
        scaled(w, h).clamp(floor, ludion_engine::MAX_RENDER_WIDTH.max(floor)),
        height,
    )
}

/// Where the engine comes from: a game the boot thread builds from its builder (a packaged host, and
/// `run`), or an engine the caller already built and prepared — `ludion serve`, which hosts an
/// arbitrary built-in scene through no game builder.
// Each is built once and moved onto the boot thread whole; boxing would only add indirection.
#[allow(clippy::large_enum_variant)]
pub(crate) enum Source {
    Game {
        builder: EngineBuilder,
        roots: LaunchRoots,
    },
    /// A fully prepared engine, its recording armed by the caller; `record_path` feeds only the
    /// header, so [`StartOptions::record`] must be `None`.
    #[cfg(feature = "wire")]
    Built {
        engine: Engine,
        scene: PathBuf,
        record_path: Option<PathBuf>,
    },
}

/// Sends an input event into the core's intake from any thread — [`Embedded::inject`]'s handle, for a
/// shell whose device-event forwarder outlives borrowing the core.
#[derive(Clone)]
pub(crate) struct Injector(Sender<StampedCommand>);

impl Injector {
    /// Fire-and-forget `input.inject` of an already-serialized event.
    #[cfg_attr(not(feature = "window"), allow(dead_code))]
    pub(crate) fn inject_value_at(
        &self,
        event: serde_json::Value,
        arrived: Option<Instant>,
        motion_total: Option<[f64; 2]>,
    ) {
        let (stamped, _reply) = StampedCommand::new(Command::InputInject(InputInjectParams {
            frame: None,
            event,
        }));
        let _ = self.0.send(
            stamped
                .with_arrival(arrived)
                .with_motion_total(motion_total),
        );
    }

    /// [`inject_value_at`](Injector::inject_value_at) without an arrival stamp.
    pub(crate) fn inject_value(&self, event: serde_json::Value) {
        self.inject_value_at(event, None, None);
    }
}

/// What a derived render extent follows.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Follow {
    /// The host's safe area ([`safe_render_extent`]), re-derived by `resize`.
    SafeArea,
    /// The surface's physical size ([`window_render_extent`]), re-derived by `follow_surface`.
    Surface,
}

/// The surface's size and safe rect, kept as host state so a resize that arrives before the boot has
/// attached the surface is not lost. Never part of the world.
struct ResizeSlot {
    size: (u32, u32),
    safe: Option<HostRect>,
    /// The render extent a host rule chose, and which rule, when the host lets it (no explicit
    /// extent); `None` leaves the extent alone on every resize.
    derived: Option<(Follow, (u32, u32))>,
    present: Option<PresentSize>,
}

type SharedResize = Arc<Mutex<ResizeSlot>>;

fn lock(slot: &SharedResize) -> std::sync::MutexGuard<'_, ResizeSlot> {
    slot.lock().unwrap_or_else(PoisonError::into_inner)
}

/// How [`Embedded::stop`] reaches the boot thread: the sim loop's signal, and for a listener host
/// also the listener loop's wake-up.
enum Stopper {
    Sim(ShutdownSignal),
    #[cfg(feature = "wire")]
    Listener(ShutdownSignal, Sender<()>),
}

impl Stopper {
    fn signal(&self) -> &ShutdownSignal {
        match self {
            Stopper::Sim(signal) => signal,
            #[cfg(feature = "wire")]
            Stopper::Listener(signal, _) => signal,
        }
    }

    /// What a host of this shape is given once it is seen running, counted from then; `None` leaves
    /// it the time it had.
    fn running_limit(&self) -> Option<Duration> {
        match self {
            Stopper::Sim(_) => None,
            #[cfg(feature = "wire")]
            Stopper::Listener(..) => Some(host::LISTENER_STOP_LIMIT),
        }
    }

    /// The sim first, so that no tick follows the stop; then the listener loop.
    fn request(&self, reason: StopReason) {
        self.signal().stop(reason);
        #[cfg(feature = "wire")]
        if let Stopper::Listener(_, wake) = self {
            let _ = wake.try_send(());
        }
    }
}

/// A dropped host asks for the stop: a boot that is still loading looks for a signal, and a listener
/// host's boot thread and server hold signals of their own, so this one going away tells them nothing.
impl Drop for Stopper {
    fn drop(&mut self) {
        self.request(StopReason::Other);
    }
}

/// The receiving half of a [`Stopper`], owned by the boot thread.
enum StopWait {
    Sim(ShutdownReceiver),
    /// The pair the listener's server is bound with, and the listener loop's wake-up.
    #[cfg(feature = "wire")]
    Listener((ShutdownSignal, ShutdownReceiver), Receiver<()>),
}

impl StopWait {
    fn sim(&self) -> &ShutdownReceiver {
        match self {
            StopWait::Sim(receiver) => receiver,
            #[cfg(feature = "wire")]
            StopWait::Listener((_, receiver), _) => receiver,
        }
    }
}

/// What a touch did, for the host that forwarded it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TouchOutcome {
    /// The touch went through the layout (it may have hit no control).
    Mapped,
    /// The core was suspended: this touch resumed it and is swallowed. The host hides its
    /// tap-to-resume view.
    Resumed,
    /// The game has no touch layout and the core is running: nothing to map.
    NoLayout,
}

/// The touch mapper and whether a suspended core waits for a touch to resume it.
struct TouchHost {
    mapper: Option<TouchMapper>,
    awaiting_resume: bool,
}

/// How long [`Embedded::suspend`] and [`Embedded::resume`] wait for the sim thread. Above a
/// backgrounded `nextDrawable` timeout (~1 s), well under iOS's ~5 s background budget.
const SUSPEND_GRACE: Duration = Duration::from_secs(2);

/// A running embedded engine. Dropping it without [`stop`](Self::stop) still ends the host — the
/// intake closes — but does not wait for it or report how it ended.
pub struct Embedded {
    intake: Sender<StampedCommand>,
    stopper: Stopper,
    resize: SharedResize,
    /// Locked before `resize` when both are held.
    touch: Mutex<TouchHost>,
    ended: Receiver<()>,
    render_fault: Receiver<Diagnostic>,
    #[cfg_attr(not(feature = "window"), allow(dead_code))]
    cursor_lock: Receiver<CursorGrab>,
    #[cfg_attr(not(feature = "window"), allow(dead_code))]
    window_mode: Receiver<ludion_engine::WindowMode>,
    /// The sender the window host reports the window's actual mode with.
    #[cfg_attr(not(feature = "window"), allow(dead_code))]
    window_mode_report: Sender<ludion_engine::WindowMode>,
    /// The engine's rumble commands for the pad thread, and the sender the host stops them with.
    #[cfg_attr(not(feature = "window"), allow(dead_code))]
    rumble: Receiver<ludion_core::rumble::RumbleCommand>,
    #[cfg_attr(not(feature = "window"), allow(dead_code))]
    rumble_stop: Sender<ludion_core::rumble::RumbleCommand>,
    /// Set by the boot thread once it serves its intake; until then a transition is queued, not awaited.
    running: Arc<AtomicBool>,
    scene: PathBuf,
    boot: JoinHandle<bool>,
}

// The builder moves to the boot thread; a non-`Send` registration or system would break here.
const _: fn() = || {
    fn is_send<T: Send>() {}
    is_send::<EngineBuilder>();
};

/// Everything the boot thread needs, moved onto it whole.
struct Boot {
    prep: Prep,
    scene: PathBuf,
    /// The recording path the header prints: the option's, or a built engine's own.
    record_path: Option<PathBuf>,
    surface: Option<Surface>,
    options: StartOptions,
    intake: Receiver<StampedCommand>,
    stop: StopWait,
    resize: SharedResize,
    running: Arc<AtomicBool>,
    /// The engine's channel for a fatal render fault, armed in `run_boot`.
    render_fault: Sender<Diagnostic>,
    /// The engine's channel for pointer-lock changes, armed in `run_boot`.
    cursor_lock: Sender<CursorGrab>,
    /// The engine's channel for the player's window-mode requests, armed in `run_boot`.
    window_mode: Sender<ludion_engine::WindowMode>,
    /// The window host's reports of the actual window mode, armed in `run_boot`.
    window_mode_reports: Receiver<ludion_engine::WindowMode>,
    /// The engine's channel for rumble commands, armed in `run_boot`.
    rumble: Sender<ludion_core::rumble::RumbleCommand>,
}

/// How the boot thread gets its engine.
#[allow(clippy::large_enum_variant)]
enum Prep {
    Game {
        builder: EngineBuilder,
        quality: QualitySetting,
        /// Whether a flag or the environment named `quality`, which then pins it over the player's file.
        quality_named: bool,
        render_size: Option<(u32, u32)>,
        /// For an argv mode: the roots its paths resolve against.
        #[cfg(feature = "wire")]
        roots: LaunchRoots,
    },
    #[cfg(feature = "wire")]
    Ready(Engine),
}

impl Embedded {
    /// Starts the engine and returns at once; the scene load and the renderer run on a spawned
    /// thread. `roots` is where content is read from and the profile is written — the same two
    /// directories [`launch`](crate::launch) takes; the scene is the builder's `default_scene`
    /// resolved against `roots.content`.
    ///
    /// # Errors
    /// `L0014`/`L0016`/`L0017` for a malformed `LUDION_THREADS` / `LUDION_QUALITY` /
    /// `LUDION_RENDER_SIZE`, `L0019` for a builder with no default scene, `L0038` for a default
    /// scene that differs from the content root's `ludion.toml` (`L0023` when that does not load),
    /// and `L3047` for `restore` together with `record` — all before anything is built. A failure
    /// *after* this returns (a bad scene, no GPU adapter, a taken port) prints its diagnostic to
    /// stderr and ends the host: [`ended`](Self::ended) disconnects and [`stop`](Self::stop)
    /// reports failure.
    pub fn start(
        builder: EngineBuilder,
        roots: LaunchRoots,
        surface: Option<Surface>,
        options: StartOptions,
    ) -> Result<Embedded, Diagnostic> {
        Self::start_from(Source::Game { builder, roots }, surface, options)
    }

    /// [`start`](Self::start) over either source of an engine.
    ///
    /// # Errors
    /// As [`start`](Self::start); a [`Source::Built`] engine has already been through its own checks.
    pub(crate) fn start_from(
        source: Source,
        surface: Option<Surface>,
        options: StartOptions,
    ) -> Result<Embedded, Diagnostic> {
        let start_size = surface
            .as_ref()
            .map(|s| (s.width, s.height))
            .or(options.size)
            .unwrap_or((0, 0));
        let (prep, scene, record_path, derived, layout) = match source {
            Source::Game { builder, roots } => {
                // A replay starts from the scene's initial state, which a restored world is not.
                if options.restore.is_some() && options.record.is_some() {
                    return Err(Diagnostic::new(
                        code::RECORDING_ARM_REFUSED,
                        "a recording cannot arm on a restored world: `restore` and `record` were both set",
                    )
                    .with_help("record a session from its scene, or restore without recording"));
                }
                // Resolved before anything is built, so a malformed setting refuses to start rather
                // than failing partway into a boot. A packaged host passes none of the overrides, so
                // the environment alone decides.
                ludion_core::par::set_startup_threads(options.threads)
                    .map_err(|invalid| invalid.diagnostic())?;
                let quality = ludion_engine::resolve_startup_quality(
                    options.quality.as_deref(),
                    options.packaged_quality.as_deref(),
                )?;
                let quality_named =
                    ludion_engine::startup_quality_named(options.quality.as_deref());
                let explicit_size =
                    ludion_engine::resolve_startup_render_size(options.render_size.as_deref())?;
                // A named extent (option, environment or the builder's own call) wins; otherwise a
                // host's safe area, or a following window, chooses one.
                let named = explicit_size.or(builder.render_size_hint());
                let derived = match (named, options.safe_rect) {
                    (None, Some(safe)) => Some((
                        Follow::SafeArea,
                        safe_render_extent(safe.width, safe.height),
                    )),
                    // A recording never silently departs from the default extent: `record` pins it.
                    (None, None) if options.follow_surface && options.record.is_none() => {
                        window_render_extent(start_size.0, start_size.1)
                            .map(|extent| (Follow::Surface, extent))
                    }
                    _ => None,
                };
                // The builder's own extent applies at build.
                let render_size = explicit_size.or(derived.map(|(_, extent)| extent));

                crate::host::check_default_scene(builder.default_scene_hint(), &roots.content)?;
                // The named scene, else the builder's own default, resolved against the content root:
                // a builder with neither cannot be hosted.
                let scene = match options
                    .scene
                    .as_deref()
                    .or_else(|| builder.default_scene_hint())
                {
                    Some(hint) => roots.content.join(hint),
                    None => return Err(no_default_scene()),
                };
                // Read before anything is built: a malformed layout refuses the start.
                let layout = TouchLayout::load_beside(&scene)?;

                // The writable half. Content may sit in a read-only bundle, so the profile persists
                // under its own root instead of beside the scene.
                #[cfg(feature = "wire")]
                let argv_roots = roots.clone();
                let builder = builder.save_root(&roots.save);
                let prep = Prep::Game {
                    builder,
                    quality,
                    quality_named,
                    render_size,
                    #[cfg(feature = "wire")]
                    roots: argv_roots,
                };
                (prep, scene, options.record.clone(), derived, layout)
            }
            #[cfg(feature = "wire")]
            Source::Built {
                engine,
                scene,
                record_path,
            } => {
                debug_assert!(
                    options.record.is_none(),
                    "a built engine arms its own recording"
                );
                (Prep::Ready(engine), scene, record_path, None, None)
            }
        };

        let (intake_tx, intake_rx) = crossbeam_channel::unbounded();
        let (stopper, stop) = stop_pair(&options);
        let resize = Arc::new(Mutex::new(ResizeSlot {
            size: start_size,
            safe: options.safe_rect,
            derived,
            present: None,
        }));
        // Held by the boot thread for its whole life: it disconnects when the host ends on its own.
        let (ended_tx, ended) = crossbeam_channel::bounded::<()>(0);

        let (fault_tx, render_fault) = crossbeam_channel::bounded::<Diagnostic>(1);
        let (lock_tx, cursor_lock) = crossbeam_channel::unbounded::<CursorGrab>();
        let (window_mode_tx, window_mode) =
            crossbeam_channel::unbounded::<ludion_engine::WindowMode>();
        let (window_mode_report_tx, window_mode_reports) =
            crossbeam_channel::unbounded::<ludion_engine::WindowMode>();
        let (rumble_tx, rumble) = crossbeam_channel::unbounded();
        let rumble_stop = rumble_tx.clone();

        let running = Arc::new(AtomicBool::new(false));
        let boot = Boot {
            prep,
            scene: scene.clone(),
            record_path,
            surface,
            options,
            intake: intake_rx,
            stop,
            resize: resize.clone(),
            running: running.clone(),
            render_fault: fault_tx,
            cursor_lock: lock_tx,
            window_mode: window_mode_tx,
            window_mode_reports,
            rumble: rumble_tx,
        };
        // The scene load used to run on `main`'s stack; keep its headroom on the boot thread.
        let handle = std::thread::Builder::new()
            .name("ludion-sim".into())
            .stack_size(8 << 20)
            .spawn(move || {
                let _ended = ended_tx;
                run_boot(boot)
            })
            .map_err(|error| {
                Diagnostic::new(
                    code::PROTOCOL_ENGINE_UNAVAILABLE,
                    format!("could not spawn the sim thread: {error}"),
                )
            })?;

        Ok(Embedded {
            intake: intake_tx,
            stopper,
            resize,
            touch: Mutex::new(TouchHost {
                mapper: layout.map(TouchMapper::new),
                awaiting_resume: false,
            }),
            ended,
            render_fault,
            cursor_lock,
            window_mode,
            window_mode_report: window_mode_report_tx,
            rumble,
            rumble_stop,
            running,
            scene,
            boot: handle,
        })
    }

    /// The scene the host loads, resolved against the content root.
    pub fn scene(&self) -> &Path {
        &self.scene
    }

    /// Queues one input event for the next tick, exactly as a wire client's `input.inject` would —
    /// a session driven through here records what any other client's does. This is the seam a native
    /// shell's touch mapper feeds with the pad events it emits. Fire-and-forget: an event for a host
    /// that has ended is dropped.
    pub fn inject(&self, event: InputEvent) {
        let event = serde_json::to_value(event).expect("an input event serializes");
        self.injector().inject_value(event);
    }

    /// A cloneable handle onto [`inject`](Self::inject)'s intake for a thread that outlives a borrow.
    #[cfg_attr(not(feature = "window"), allow(dead_code))]
    pub(crate) fn injector(&self) -> Injector {
        Injector(self.intake.clone())
    }

    /// Where the engine reports a fatal render fault (a lost device `L2011`, a stalled GPU `L2013`,
    /// a dead surface `L2007`): holds at most one diagnostic at a time; the sender drops with the engine.
    pub(crate) fn render_fault(&self) -> Receiver<Diagnostic> {
        self.render_fault.clone()
    }

    /// Where the engine reports each change of the game's pointer-grab request; the sender drops
    /// with the engine.
    #[cfg_attr(not(feature = "window"), allow(dead_code))]
    pub(crate) fn cursor_lock_requests(&self) -> Receiver<CursorGrab> {
        self.cursor_lock.clone()
    }

    /// Where the engine sends the player's window-mode requests, for the window host.
    #[cfg_attr(not(feature = "window"), allow(dead_code))]
    pub(crate) fn window_mode_requests(&self) -> Receiver<ludion_engine::WindowMode> {
        self.window_mode.clone()
    }

    /// Tells the engine the window's actual mode, for
    /// [`SettingsView::live_window_mode`](ludion_engine::SettingsView::live_window_mode).
    #[cfg_attr(not(feature = "window"), allow(dead_code))]
    pub(crate) fn report_window_mode(&self, mode: ludion_engine::WindowMode) {
        let _ = self.window_mode_report.send(mode);
    }

    /// Where the engine sends its rumble commands, for the window host's pad thread.
    #[cfg_attr(not(feature = "window"), allow(dead_code))]
    pub(crate) fn rumble_commands(&self) -> Receiver<ludion_core::rumble::RumbleCommand> {
        self.rumble.clone()
    }

    /// Stops every playing rumble effect without going through the sim (focus loss).
    #[cfg_attr(not(feature = "window"), allow(dead_code))]
    pub(crate) fn stop_rumble(&self) {
        let _ = self
            .rumble_stop
            .send(ludion_core::rumble::RumbleCommand::StopAll);
    }

    /// The surface's present handle, once the boot has attached it: the frame size the last present
    /// drew, for mapping a cursor through the blit's own geometry.
    #[cfg_attr(not(feature = "window"), allow(dead_code))]
    pub(crate) fn present_size(&self) -> Option<PresentSize> {
        lock(&self.resize).present.clone()
    }

    /// Tells the host the surface's new size and safe rect (`None`: the whole surface), in physical
    /// pixels. Before the surface is attached (or with none) it only records them; the boot applies
    /// the latest on attaching. When the safe rect chose the render extent, a rect of another aspect
    /// moves it with a `render.size` through the intake, as any client's would.
    pub fn resize(&self, width: u32, height: u32, safe: Option<HostRect>) {
        let mut slot = lock(&self.resize);
        slot.size = (width, height);
        slot.safe = safe;
        if let Some(present) = &slot.present {
            present.set(width, height);
            present.set_rect(safe);
        }
        if !matches!(slot.derived, Some((Follow::SafeArea, _))) {
            return;
        }
        let Some(safe) = safe else { return };
        self.move_derived_extent(
            &mut slot,
            Follow::SafeArea,
            safe_render_extent(safe.width, safe.height),
        );
    }

    /// Moves a render extent that follows the surface to the surface's physical size `w`×`h`
    /// ([`window_render_extent`]) with a `render.size` through the intake, as any client's would. A
    /// zero size (a minimized window) and an extent that was named or pinned leave it alone. The
    /// host debounces a drag before calling this.
    #[cfg_attr(not(feature = "window"), allow(dead_code))]
    pub(crate) fn follow_surface(&self, w: u32, h: u32) {
        let Some(wanted) = window_render_extent(w, h) else {
            return;
        };
        let mut slot = lock(&self.resize);
        self.move_derived_extent(&mut slot, Follow::Surface, wanted);
    }

    /// Sends `render.size` for `wanted` when `rule` derived the extent and it differs.
    fn move_derived_extent(&self, slot: &mut ResizeSlot, rule: Follow, wanted: (u32, u32)) {
        let Some((current_rule, current)) = slot.derived else {
            return;
        };
        if current_rule != rule || current == wanted {
            return;
        }
        slot.derived = Some((rule, wanted));
        let (stamped, _reply) = StampedCommand::new(Command::RenderSize(RenderSizeParams {
            width: Some(wanted.0),
            height: Some(wanted.1),
        }));
        let _ = self.intake.send(stamped);
    }

    /// Pauses the sim, blocking until the sim thread confirms. A paused engine advances no frame, so
    /// nothing is presented or submitted — the state a backgrounded app must be in. While the boot is
    /// still loading (a scene, an argv mode) nothing answers, so the pause is queued and this returns
    /// at once: the intake is ordered, so the engine comes up paused.
    ///
    /// # Errors
    /// `L3009` if the host has ended (or failed to boot) instead of answering. `L3023` if the sim
    /// thread did not confirm within 2 s; the pause stays queued and applies at the sim's next pass
    /// boundary.
    pub fn suspend(&self) -> Result<(), Diagnostic> {
        // Held controls return to rest first, so a finger down at suspension leaves nothing stuck.
        {
            let mut touch = self.touch_host();
            if let Some(mapper) = &mut touch.mapper {
                for event in mapper.release_all() {
                    self.inject(event);
                }
            }
            touch.awaiting_resume = true;
        }
        self.request_settled(Command::SimPause)
    }

    /// Resumes the sim, blocking until the sim thread confirms — or, while the boot is still
    /// loading, queueing the resume and returning at once, as [`suspend`](Self::suspend) does.
    ///
    /// # Errors
    /// `L3009` if the host has ended. `L3023` if the sim thread did not confirm within 2 s; the
    /// resume stays queued.
    pub fn resume(&self) -> Result<(), Diagnostic> {
        self.touch_host().awaiting_resume = false;
        self.request_settled(Command::SimResume)
    }

    /// Feeds one touch (`x`/`y` in surface pixels, the space of [`resize`](Self::resize)'s safe rect)
    /// through the game's touch layout, injecting the pad events it maps to.
    ///
    /// After [`suspend`](Self::suspend) the first touch to begin resumes the core instead and is
    /// swallowed, so the tap that wakes the game never presses a control — [`TouchOutcome::Resumed`],
    /// even for a game with no layout.
    pub fn touch(&self, id: u64, phase: TouchPhase, x: f32, y: f32) -> TouchOutcome {
        let mut touch = self.touch_host();
        if touch.awaiting_resume && phase == TouchPhase::Began {
            touch.awaiting_resume = false;
            if let Some(mapper) = &mut touch.mapper {
                for event in mapper.swallow(id) {
                    self.inject(event);
                }
            }
            let _ = self.request_settled(Command::SimResume);
            return TouchOutcome::Resumed;
        }
        let Some(mapper) = &mut touch.mapper else {
            return TouchOutcome::NoLayout;
        };
        let safe = self.safe_rect();
        for event in mapper.touch(id, phase, x, y, safe) {
            self.inject(event);
        }
        TouchOutcome::Mapped
    }

    /// The touch controls to draw, resolved against the current safe rect; empty for a game with no
    /// layout.
    pub fn touch_controls(&self) -> Vec<TouchControl> {
        let touch = self.touch_host();
        let safe = self.safe_rect();
        touch
            .mapper
            .as_ref()
            .map_or_else(Vec::new, |mapper| mapper.controls(safe))
    }

    fn touch_host(&self) -> std::sync::MutexGuard<'_, TouchHost> {
        self.touch.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The safe rect, or the whole surface when the host gave none.
    fn safe_rect(&self) -> HostRect {
        let slot = lock(&self.resize);
        slot.safe.unwrap_or(HostRect {
            x: 0,
            y: 0,
            width: slot.size.0,
            height: slot.size.1,
        })
    }

    /// A receiver that disconnects when the host ends on its own — a failed boot, an in-process or
    /// wire `engine.shutdown`, a panic. Nothing is ever sent on it.
    pub fn ended(&self) -> Receiver<()> {
        self.ended.clone()
    }

    /// Stops the host and waits for it: the sim loop's last act flushes an armed recording, so the
    /// `.lrp` is whole when this returns. [`ExitCode::FAILURE`] if the boot failed, the recording could
    /// not be ended (a full disk, say), the sim thread panicked, or it did not end in time (`L4022`,
    /// the thread left detached).
    ///
    /// A boot that is still loading gets [`SIM_STOP_GRACE`], and runs no tick once it has loaded. A
    /// listener host that is running is given longer, for the server's own shutdown.
    pub fn stop(self) -> ExitCode {
        self.stop_and_wait().unwrap_or_else(|stuck| {
            console::error_line(stuck);
            ExitCode::FAILURE
        })
    }

    /// [`stop`](Self::stop), handing back the `L4022` of a host that did not end in time.
    fn stop_and_wait(self) -> Result<ExitCode, Diagnostic> {
        self.request_stop(StopReason::Other);
        // Dropping the intake ends a loop that missed the signal.
        drop(self.intake);
        // A load, a wedged tick or a slow teardown must not hang the caller.
        let joined = join_boot(
            self.boot,
            &self.running,
            SIM_STOP_GRACE,
            self.stopper.running_limit(),
            self.stopper.signal(),
        )?;
        Ok(match joined {
            Ok(true) => ExitCode::SUCCESS,
            Ok(false) => ExitCode::FAILURE,
            Err(payload) => {
                console::error_line(ludion_engine::live::sim_thread_panicked(payload.as_ref()));
                ExitCode::FAILURE
            }
        })
    }

    /// Gives up on a boot thread that did not end `waited` after a stop was asked for: reports `L4022`
    /// with what the sim says it is doing, drops the handle without joining (the thread stays
    /// detached) and returns [`ExitCode::FAILURE`]. The audio sink lives on the boot thread, so
    /// nothing on the calling thread needs releasing first.
    #[cfg_attr(not(feature = "window"), allow(dead_code))]
    pub(crate) fn abandon(self, waited: Duration) -> ExitCode {
        console::error_line(sim_thread_stuck(self.stopper.signal().activity(), waited));
        ExitCode::FAILURE
    }

    /// Asks the boot thread to wind down without waiting for it. [`stop`](Self::stop) joins it; a host
    /// whose main thread the boot needs while it unwinds waits on [`ended`](Self::ended) first.
    pub(crate) fn request_stop(&self, reason: StopReason) {
        self.stopper.request(reason);
    }

    /// Waits at most `limit` for a running sim loop's ending, last tick included: what it saves is on
    /// disk on return. Waits for neither the engine's drop nor the boot thread, and not at all for a
    /// boot that has not run a tick. [`stop`](Self::stop) still reports how the host ended.
    #[cfg_attr(not(feature = "window"), allow(dead_code))]
    pub(crate) fn wait_written(&self, limit: Duration) {
        if self.running.load(Ordering::Acquire) {
            let _ = self.stopper.signal().wait_outcome(limit);
        }
    }

    /// [`request_within`](Self::request_within) once the boot serves its intake; before that, queues
    /// the command and returns without waiting, so a UI thread never parks behind a scene load. A boot
    /// that has already ended still fails.
    fn request_settled(&self, command: Command) -> Result<(), Diagnostic> {
        if self.running.load(Ordering::Acquire) {
            return self.request_within(command, SUSPEND_GRACE).map(drop);
        }
        let (stamped, _reply) = StampedCommand::new(command);
        self.intake.send(stamped).map_err(|_| host_gone())
    }

    /// Runs one command through the sim thread, giving up after `grace` with `L3023`. The command stays
    /// queued and applies when the sim next reaches a pass boundary.
    fn request_within(
        &self,
        command: Command,
        grace: Duration,
    ) -> Result<ResponseBody, Diagnostic> {
        let method = command.method();
        let (stamped, reply) = StampedCommand::new(command);
        self.intake.send(stamped).map_err(|_| host_gone())?;
        match reply.recv_timeout(grace) {
            Ok(result) => result.map(|dispatched| dispatched.body),
            Err(crossbeam_channel::RecvTimeoutError::Disconnected) => Err(host_gone()),
            Err(crossbeam_channel::RecvTimeoutError::Timeout) => Err(Diagnostic::new(
                code::PROTOCOL_SIM_STALLED,
                format!(
                    "the sim thread did not confirm `{method}` within {} s",
                    grace.as_secs()
                ),
            )
            .with_help(
                "the transition stays queued and applies at the sim's next pass boundary; a sim \
                 that never answers is wedged (see L3023)",
            )),
        }
    }

    /// Runs one command through the sim thread and returns its answer, waiting without bound: a
    /// test's long `sim.step` is the reason. Production waits go through
    /// [`request_within`](Self::request_within).
    #[cfg(test)]
    pub(crate) fn request(&self, command: Command) -> Result<ResponseBody, Diagnostic> {
        let (stamped, reply) = StampedCommand::new(command);
        self.intake.send(stamped).map_err(|_| host_gone())?;
        match reply.recv() {
            Ok(result) => result.map(|dispatched| dispatched.body),
            // The reply sender dropped unanswered: the host ended with the command still queued.
            Err(_) => Err(host_gone()),
        }
    }
}

/// The stop channels matching the host shape: every host's sim loop takes a signal, and a listener
/// loop also selects over a plain channel.
fn stop_pair(options: &StartOptions) -> (Stopper, StopWait) {
    let (signal, receiver) = ludion_engine::live::shutdown_channel();
    #[cfg(feature = "wire")]
    if options.listen.is_some() {
        let (tx, rx) = crossbeam_channel::bounded(1);
        let stopper = Stopper::Listener(signal.clone(), tx);
        return (stopper, StopWait::Listener((signal, receiver), rx));
    }
    let _ = options;
    (Stopper::Sim(signal), StopWait::Sim(receiver))
}

/// Waits for a boot thread that was asked to stop: `limit` from the call, and `running_limit`, if
/// there is one, from the moment `running` is seen. A thread that outlasts it is left detached, and
/// the answer is the `L4022` naming its activity.
#[allow(clippy::disallowed_methods)] // a host's patience is wall-clock time; the sim never sees it
fn join_boot<T>(
    boot: JoinHandle<T>,
    running: &AtomicBool,
    mut limit: Duration,
    mut running_limit: Option<Duration>,
    signal: &ShutdownSignal,
) -> Result<std::thread::Result<T>, Diagnostic> {
    let mut since = Instant::now();
    while !boot.is_finished() {
        if running.load(Ordering::Acquire)
            && let Some(longer) = running_limit.take()
        {
            limit = longer;
            since = Instant::now();
        }
        if Instant::now().duration_since(since) >= limit {
            return Err(sim_thread_stuck(signal.activity(), limit));
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    Ok(boot.join())
}

/// Applies the host-level render settings `options` names to the freshly built `engine`. An unset
/// field leaves the builder's default alone.
pub(crate) fn apply_host_settings(engine: &mut ludion_engine::Engine, options: &StartOptions) {
    if let Some(mode) = options.anti_aliasing {
        engine.set_anti_aliasing(mode);
    }
    // After the startup quality, which pins a named one past this default.
    if options.flat_clouds {
        engine.default_to_flat_clouds();
    }
    if options.gradient_sky {
        engine.default_to_gradient_sky();
    }
}

/// The boot thread's whole life: build the engine, take the surface, then run the loop until stop.
/// Prints its own diagnostics; `false` is a failed boot.
fn run_boot(boot: Boot) -> bool {
    let Boot {
        prep,
        scene,
        record_path,
        surface,
        #[cfg_attr(not(test), allow(unused_mut))]
        mut options,
        intake,
        stop,
        resize,
        running,
        render_fault,
        cursor_lock,
        window_mode,
        window_mode_reports,
        rumble,
    } = boot;

    let mut engine = match prep {
        Prep::Game {
            builder,
            quality,
            quality_named,
            render_size,
            #[cfg(feature = "wire")]
            roots,
        } => {
            // A named mode (`--replay-verify`, …) runs here in place of hosting, and its verdict is
            // its own to print.
            #[cfg(feature = "wire")]
            let builder = match options.argv.as_deref().and_then(parse_run_argv) {
                Some(args) => {
                    stop.sim().set_argv_mode(true);
                    match crate::run_short_circuit(builder, &args, &roots) {
                        Ok(code) => return code == ExitCode::SUCCESS,
                        Err((builder, _scene)) => {
                            stop.sim().set_argv_mode(false);
                            builder
                        }
                    }
                }
                None => builder,
            };
            let Ok(mut engine) = crate::prepare_game_engine(
                builder,
                &scene,
                options.restore.as_deref(),
                options.dev_session.as_deref(),
                quality,
                quality_named,
                options.live_textures(),
                options.live_probes(),
                render_size,
            ) else {
                return false;
            };
            apply_host_settings(&mut engine, &options);
            // Dev-only shader hot reload: `ludion dev` forwards `--dev-shaders` so its WGSL fast path
            // can round-trip a shader edit over the wire.
            if options.dev_shaders {
                engine.enable_shader_reload();
            }
            // Arm recording before the engine moves into its loop — a host-side switch, not a
            // protocol command — so the session header captures this run's scene reference and seed.
            if let Some(record_path) = &options.record {
                // Creating the file truncates it, and by now it may hold the finished recording of
                // the host that replaced this one.
                if stop.sim().is_signalled() {
                    return end_early(engine, stop.sim());
                }
                let sink = match File::create(record_path) {
                    Ok(sink) => sink,
                    Err(error) => {
                        return fail(
                            Diagnostic::new(
                                code::OUTPUT_IO,
                                format!(
                                    "could not create replay session `{}`: {error}",
                                    record_path.display()
                                ),
                            )
                            .with_help(
                                "check that the destination directory exists and is writable",
                            ),
                        );
                    }
                };
                if let Err(diagnostic) = engine.set_recording(sink) {
                    return fail(diagnostic);
                }
            }
            engine
        }
        #[cfg(feature = "wire")]
        Prep::Ready(engine) => engine,
    };

    if options.paused
        && let Err(diagnostic) = engine.execute(Command::SimPause)
    {
        return fail(diagnostic);
    }

    engine.arm_render_fault_notify(render_fault);
    engine.set_cursor_lock_sender(cursor_lock);
    engine.set_window_mode_sender(window_mode);
    engine.set_window_mode_reports(window_mode_reports);
    engine.set_rumble_sender(rumble);

    // Before any renderer exists, and before a listener moves the engine onto its own sim thread.
    let attached = surface.is_some();
    // The surface borrows from its instance for as long as the host runs: kept here, it drops after
    // the engine that owns the surface.
    let mut _instance = None;
    if let Some(Surface {
        instance,
        surface,
        width,
        height,
        look_motion,
    }) = surface
    {
        if let Some(look) = look_motion {
            engine.set_look_motion(look);
        }
        let present = match engine.attach_surface(&instance, surface, width, height) {
            Ok(present) => present,
            Err(diagnostic) => return fail(diagnostic),
        };
        let mut slot = lock(&resize);
        if slot.size != (width, height) {
            present.set(slot.size.0, slot.size.1);
        }
        present.set_rect(slot.safe);
        slot.present = Some(present);
        _instance = Some(instance);
    }

    let project_root = engine.project_root().to_path_buf();
    let caps = match host::voice_caps(&project_root) {
        Ok(caps) => caps,
        Err(diagnostic) => return fail(diagnostic),
    };
    let audio = host::wire_audio(&mut engine, project_root, caps);

    // From here the boot only serves its intake: transitions are answered, not queued.
    running.store(true, Ordering::Release);
    // A listener host is the one that took a `Listener` stop channel; it forwards the core's intake
    // into the server it binds. Every other host runs the sim loop right here.
    #[cfg(feature = "wire")]
    let shutdown = match stop {
        StopWait::Listener(sim, wake) => {
            // Binding starts a sim, and a game's first tick can take the player's suspended run.
            if sim.1.is_signalled() {
                // The audio session ends once the engine's sender is gone, so the engine goes first.
                let ended_well = end_early(engine, &sim.1);
                return after_audio(audio, ended_well);
            }
            let addr = options
                .listen
                .as_deref()
                .expect("a listener host names its address");
            #[cfg(test)]
            if let Some(hook) = options.hooks.before_sim.take() {
                hook();
            }
            #[cfg(test)]
            let after_bind = options.hooks.after_bind.take();
            let after_bind = |_server: &ludion_server::Server| {
                #[cfg(test)]
                if let Some(hook) = after_bind {
                    hook(_server.wire_shutdown());
                }
            };
            let ended_well = host_listener(
                engine,
                addr,
                host::HostOptions {
                    scene: &scene,
                    record_path: record_path.as_deref(),
                    paused: options.paused,
                    window: attached,
                    print_schema_hash: options.print_schema_hash,
                    window_flag: options.window_flag,
                },
                &intake,
                &wake,
                sim,
                after_bind,
            );
            return after_audio(audio, ended_well);
        }
        StopWait::Sim(shutdown) => shutdown,
    };
    #[cfg(not(feature = "wire"))]
    let StopWait::Sim(shutdown) = stop;
    // Only the listener's header reads these.
    #[cfg(not(feature = "wire"))]
    let _ = (record_path, attached);
    #[cfg(test)]
    if let Some(hook) = options.hooks.before_sim.take() {
        hook();
    }
    // No listener, so no transport: the loop still presents into an attached surface.
    let ended_well = match run_live(engine, intake, shutdown, None) {
        Ok(()) => true,
        Err(diagnostic) => fail(diagnostic),
    };
    after_audio(audio, ended_well)
}

/// Ends a boot that a stop reached before its sim started: an armed recording is closed and the
/// engine dropped. Returns whether it ended well.
fn end_early(mut engine: Engine, stop: &ShutdownReceiver) -> bool {
    stop.set_stopping();
    match engine.stop_recording() {
        Ok(()) => true,
        Err(diagnostic) => fail(diagnostic),
    }
}

/// Waits (bounded) for the audio session to end, then passes `ended_well` through. The process may
/// exit right after the stop, and exiting while the audio thread is opening the device can deadlock
/// the exit on Windows.
fn after_audio(audio: ludion_audio::AudioSink, ended_well: bool) -> bool {
    audio.wait_timeout(host::AUDIO_STOP_GRACE);
    ended_well
}

/// The process argv as [`run`](crate::run)'s arguments. Foreign arguments (Xcode's
/// `-NSDocumentRevisionsDebugMode YES`, a launcher's own) are not `run`'s, so they warn and yield
/// `None`: the engine hosts.
#[cfg(feature = "wire")]
fn parse_run_argv(argv: &[String]) -> Option<crate::RunArgs> {
    use clap::Parser;
    match crate::RunArgs::try_parse_from(argv) {
        Ok(args) => Some(args),
        Err(error) => {
            let reason = error.to_string();
            let first = reason.lines().next().unwrap_or_default();
            crate::usage::usage_warning(format_args!(
                "ignoring the process arguments (they are not `run`'s): {first}"
            ));
            None
        }
    }
}

/// Binds the wire listener and forwards the core's intake into it until stop, `engine.shutdown`, or
/// the core's intake closes; then shuts the server down cleanly, flushing any armed recording.
/// Returns whether it ended well.
#[cfg(feature = "wire")]
fn host_listener(
    engine: Engine,
    addr: &str,
    opts: host::HostOptions<'_>,
    intake: &Receiver<StampedCommand>,
    stop: &Receiver<()>,
    sim: (ShutdownSignal, ShutdownReceiver),
    after_bind: impl FnOnce(&ludion_server::Server),
) -> bool {
    let project_root = engine.project_root().to_path_buf();
    let server = match ludion_server::Server::bind_with_shutdown(engine, addr, sim) {
        Ok(server) => server,
        Err(diagnostic) => return fail(diagnostic),
    };
    after_bind(&server);
    let asset_watch = host::watch_project(&server, &project_root);
    host::announce(&server, &opts);

    let sink = server.command_sink();
    let wire_shutdown = server.wire_shutdown();
    loop {
        crossbeam_channel::select! {
            recv(intake) -> stamped => match stamped {
                Ok(stamped) => sink.forward(stamped),
                Err(_) => break,
            },
            recv(stop) -> _ => break,
            recv(wire_shutdown) -> _ => break,
        }
    }
    drop(asset_watch);
    match server.shutdown() {
        Some(diagnostic) => fail(diagnostic),
        None => true,
    }
}

fn fail(message: impl std::fmt::Display) -> bool {
    console::error_line(message);
    false
}

fn no_default_scene() -> Diagnostic {
    Diagnostic::new(
        code::NO_DEFAULT_SCENE,
        "no default scene to host: the engine builder names none",
    )
    .with_help(
        "set one on the engine builder (`EngineBuilder::default_scene`); a host with no scene \
         argument has nowhere else to get it",
    )
}

fn host_gone() -> Diagnostic {
    Diagnostic::new(
        code::PROTOCOL_ENGINE_UNAVAILABLE,
        "the embedded engine is not running: it ended or failed to boot",
    )
    .with_help("the host's stderr carries the diagnostic that ended it")
}

#[cfg(test)]
pub(crate) mod test_game {
    //! A one-entity game whose hash a gamepad moves: the left stick's X, while South is held, drives
    //! a component the `WorldHash` covers — so an input that reached the sim is visible as a hash.

    use crate::prelude::*;
    use serde::{Deserialize, Serialize};
    use std::path::PathBuf;

    #[derive(Serialize, Deserialize, schemars::JsonSchema, Clone, Copy, Debug, Default)]
    #[serde(default)]
    struct Mover {
        x: f32,
    }

    fn drift(world: &mut World, ctx: &SystemCtx) {
        let input = world.resource::<InputState>().expect("input state");
        let stick = input.gamepad().left_stick()[0];
        let active = input.gamepad().is_held(GamepadButton::South);
        if !active {
            return;
        }
        for (mover,) in world.query::<(&mut Mover,)>() {
            mover.x += stick * ctx.dt;
        }
    }

    const SCENE: &str =
        "format: 1\nentities:\n  - name: mover\n    components:\n      Mover:\n        x: 0.0\n";

    pub(crate) fn builder_without_default_scene() -> EngineBuilder {
        Engine::builder()
            .components(|reg| reg.register::<Mover>("Mover"))
            .system("drift", drift)
    }

    pub(crate) fn builder() -> EngineBuilder {
        builder_without_default_scene().default_scene("scenes/main.yaml")
    }

    /// A fresh content root holding `scenes/main.yaml`, unique to this process and `name`.
    pub(crate) fn content_root(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("ludion-embed-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("scenes")).unwrap();
        std::fs::write(dir.join("scenes/main.yaml"), SCENE).unwrap();
        dir
    }

    /// A paused host with a queued render fault, started from a built engine.
    #[cfg(feature = "wire")]
    pub(crate) fn start_faulted(name: &str) -> crate::embed::Embedded {
        let content = content_root(name);
        let paused = crate::embed::StartOptions {
            paused: true,
            ..crate::embed::StartOptions::default()
        };
        start_faulted_with(&content, builder(), paused)
    }

    /// A host of `builder` over `content` with a render fault queued before its first pass.
    #[cfg(feature = "wire")]
    pub(crate) fn start_faulted_with(
        content: &std::path::Path,
        builder: EngineBuilder,
        options: crate::embed::StartOptions,
    ) -> crate::embed::Embedded {
        use crate::embed::{Embedded, Source};
        use ludion_core::codes::code;
        use ludion_core::diagnostics::Diagnostic;

        let scene = content.join("scenes/main.yaml");
        let mut engine = builder
            .load_scene_file(&scene)
            .unwrap_or_else(|d| panic!("{d}"));
        engine.queue_render_fault(Diagnostic::new(code::RENDER_DEVICE_LOST, "test fault"));
        Embedded::start_from(
            Source::Built {
                engine,
                scene,
                record_path: None,
            },
            None,
            options,
        )
        .unwrap_or_else(|d| panic!("{d}"))
    }
}

#[cfg(test)]
mod tests {
    #[cfg(feature = "wire")]
    use super::test_game::start_faulted;
    use super::test_game::{builder, builder_without_default_scene, content_root};
    use super::*;
    use ludion_engine::Engine;
    use ludion_protocol::WireHash;
    use ludion_protocol::command::{ComponentSetParams, QueryEntitiesParams, SimStepParams};
    use ludion_sim::{GamepadAxis, GamepadButton};
    use std::time::Duration;

    #[cfg(feature = "wire")]
    use crossbeam_channel::{RecvTimeoutError, bounded};
    #[cfg(feature = "wire")]
    use ludion_engine::RunSave;

    fn roots(content: &Path) -> LaunchRoots {
        LaunchRoots {
            content: content.to_path_buf(),
            save: content.join("save-root"),
        }
    }

    fn paused() -> StartOptions {
        StartOptions {
            paused: true,
            ..StartOptions::default()
        }
    }

    /// A host that names no texture source boots cooked; one that names `source` keeps it.
    #[test]
    fn a_hosted_engine_defaults_to_cooked_textures() {
        use ludion_engine::TextureSource;

        assert_eq!(
            StartOptions::default().live_textures(),
            TextureSource::Cooked
        );
        let source = StartOptions {
            textures: Some(TextureSource::Source),
            ..StartOptions::default()
        };
        assert_eq!(source.live_textures(), TextureSource::Source);

        let content = content_root("textures-default");
        let engine = crate::prepare_game_engine(
            builder(),
            &content.join("scenes/main.yaml"),
            None,
            None,
            QualitySetting::full(),
            false,
            StartOptions::default().live_textures(),
            StartOptions::default().live_probes(),
            None,
        )
        .unwrap_or_else(|_| panic!("the engine boots"));
        assert_eq!(engine.textures(), TextureSource::Cooked);
    }

    /// A host that names no probe source boots on the store; one that names `Fresh` keeps it.
    #[test]
    fn a_hosted_engine_defaults_to_the_probe_store() {
        use ludion_engine::ProbeSource;

        assert_eq!(StartOptions::default().live_probes(), ProbeSource::Store);
        let fresh = StartOptions {
            probes: Some(ProbeSource::Fresh),
            ..StartOptions::default()
        };
        assert_eq!(fresh.live_probes(), ProbeSource::Fresh);

        let content = content_root("probes-default");
        let engine = crate::prepare_game_engine(
            builder(),
            &content.join("scenes/main.yaml"),
            None,
            None,
            QualitySetting::full(),
            false,
            StartOptions::default().live_textures(),
            StartOptions::default().live_probes(),
            None,
        )
        .unwrap_or_else(|_| panic!("the engine boots"));
        assert_eq!(engine.probes(), ProbeSource::Store);
    }

    /// The player's settings file picks the quality and the sink's volumes at boot; a quality a flag
    /// or the environment named beats the file and pins, so a later menu request does not apply.
    #[test]
    fn a_hosted_engine_boots_on_the_players_settings_under_a_named_quality() {
        use ludion_core::audio::{AudioMessage, Bus, MixLayer};
        use ludion_engine::{QualityPreset, Settings};

        let content = content_root("settings-boot");
        let save = content.join("save-root");
        std::fs::create_dir_all(save.join("save")).unwrap();
        std::fs::write(
            save.join("save/settings.yaml"),
            "format: 1\nkind: settings\naudio:\n  master: 1.0\n  buses:\n    music: 0.5\ngraphics:\n  quality: low\n",
        )
        .unwrap();
        let boot = |named: bool, preset: &str| {
            crate::prepare_game_engine(
                builder().save_root(&save),
                &content.join("scenes/main.yaml"),
                None,
                None,
                QualitySetting::preset(preset).unwrap(),
                named,
                StartOptions::default().live_textures(),
                StartOptions::default().live_probes(),
                None,
            )
            .unwrap_or_else(|_| panic!("the engine boots"))
        };
        let request_medium = |engine: &mut Engine| {
            engine
                .world_mut()
                .resource_mut::<Settings>()
                .unwrap()
                .request_quality(QualityPreset::Medium);
            engine.advance_live();
        };

        let mut unnamed = boot(false, "full");
        assert_eq!(unnamed.quality().label, "low", "the file's preset");
        request_medium(&mut unnamed);
        assert_eq!(unnamed.quality().label, "medium", "unpinned, so it applies");

        let mut named = boot(true, "high");
        assert_eq!(named.quality().label, "high", "the flag beats the file");
        request_medium(&mut named);
        assert_eq!(
            named.quality().label,
            "high",
            "pinned: the request persists only"
        );

        // `wire_audio` seeds the sink through `set_audio_sender`, after this boot.
        let (tx, rx) = crossbeam_channel::unbounded();
        unnamed.set_audio_sender(tx);
        assert_eq!(
            rx.try_iter().collect::<Vec<_>>(),
            [AudioMessage::BusGain {
                bus: Bus::Music,
                layer: MixLayer::User,
                gain: 0.5,
                fade_frames: 0
            }]
        );
    }

    /// The host's `--aa` beats the builder default, and an unset one leaves it standing.
    #[test]
    fn a_host_aa_mode_beats_the_builder_default() {
        use ludion_engine::AntiAliasing;

        let content = content_root("aa-host");
        let boot = |options: StartOptions| {
            let mut engine = crate::prepare_game_engine(
                builder().anti_aliasing(AntiAliasing::Smaa),
                &content.join("scenes/main.yaml"),
                None,
                None,
                QualitySetting::full(),
                false,
                options.live_textures(),
                options.live_probes(),
                None,
            )
            .unwrap_or_else(|_| panic!("the engine boots"));
            apply_host_settings(&mut engine, &options);
            engine.anti_aliasing()
        };
        assert_eq!(boot(StartOptions::default()), AntiAliasing::Smaa);
        let off = StartOptions {
            anti_aliasing: Some(AntiAliasing::Off),
            ..StartOptions::default()
        };
        assert_eq!(boot(off), AntiAliasing::Off);
    }

    fn step_hash(embedded: &Embedded, ticks: u32) -> WireHash {
        let ResponseBody::Stepped { hash: Some(hash) } = embedded
            .request(Command::SimStep(SimStepParams {
                ticks: ticks.into(),
                hash: true,
            }))
            .expect("the sim thread answers the step")
        else {
            panic!("a hashed sim.step replies Stepped with a hash");
        };
        hash
    }

    /// The host runs what its intake carries and flushes the armed recording on stop — proven with no
    /// wall-clock window to race: a hashed `sim.step` is answered by the sim thread (the reply is the
    /// proof it ran), then the stop lands, and the recording written on the join replays to exactly
    /// the hash the live sim reported.
    #[test]
    #[cfg_attr(not(feature = "wire"), allow(clippy::needless_update))]
    fn stop_flushes_an_armed_recording_that_replays_to_the_live_hash() {
        let content = content_root("flush");
        let replay = content.join("session.lrp");
        let embedded = Embedded::start(
            builder(),
            roots(&content),
            None,
            StartOptions {
                paused: true,
                record: Some(replay.clone()),
                ..StartOptions::default()
            },
        )
        .unwrap_or_else(|d| panic!("{d}"));

        let live_hash = step_hash(&embedded, 3);
        assert_eq!(embedded.stop(), ExitCode::SUCCESS);

        let bytes = std::fs::read(&replay).expect("the recording reached disk on the join");
        let hashes = ludion_engine::replay_hashes_with(builder(), &bytes, content.join("scenes"))
            .expect("the flushed recording is a whole session");
        let (last_frame, last_hash) = *hashes.last().expect("the step's ticks were recorded");
        assert!(
            last_frame.as_u64() >= 3,
            "at least the three stepped ticks replay, got frame {}",
            last_frame.as_u64()
        );
        assert_eq!(
            WireHash::from_u64(last_hash.as_u64()),
            live_hash,
            "the recording replays to the hash the live sim reported"
        );
    }

    /// A scene that cannot load ends the host instead of hanging its callers: `ended` disconnects, a
    /// later transition errors, and `stop` reports failure.
    #[test]
    fn a_failed_boot_errors_suspend_disconnects_ended_and_fails_stop() {
        let content = content_root("boot-failure");
        std::fs::remove_file(content.join("scenes/main.yaml")).unwrap();
        let embedded = Embedded::start(builder(), roots(&content), None, paused())
            .unwrap_or_else(|d| panic!("{d}"));

        assert_eq!(
            embedded.ended().recv_timeout(Duration::from_secs(30)),
            Err(crossbeam_channel::RecvTimeoutError::Disconnected)
        );
        assert!(
            embedded.suspend().is_err(),
            "no sim thread is left to answer"
        );
        assert_eq!(embedded.stop(), ExitCode::FAILURE);
    }

    /// A suspend or resume during a boot that has not reached its loop returns promptly instead of
    /// parking the caller, and the engine comes up in the state the queued transitions left it.
    #[test]
    fn suspend_and_resume_during_a_blocked_boot_return_at_once() {
        let content = content_root("blocked-boot");
        let (release, gate) = crossbeam_channel::bounded::<()>(0);
        let blocked = builder().components(move |_| {
            let _ = gate.recv();
            Ok(())
        });
        let embedded = Embedded::start(blocked, roots(&content), None, StartOptions::default())
            .unwrap_or_else(|d| panic!("{d}"));
        embedded.inject(InputEvent::GamepadAxis {
            axis: GamepadAxis::LeftStickX,
            value: 1.0,
        });
        embedded.inject(InputEvent::GamepadButtonDown {
            button: GamepadButton::South,
        });

        let (done_tx, done_rx) = crossbeam_channel::bounded(1);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                let outcome = embedded.suspend().and_then(|()| embedded.resume());
                let outcome = outcome.and_then(|()| embedded.suspend());
                let _ = done_tx.send(outcome);
            });
            let outcome = done_rx.recv_timeout(Duration::from_secs(10));
            drop(release);
            assert!(
                matches!(outcome, Ok(Ok(()))),
                "the boot is still gated, yet the transitions returned: {outcome:?}"
            );
        });

        let held = step_hash(&embedded, 1);
        assert_eq!(embedded.stop(), ExitCode::SUCCESS);

        let reference = Embedded::start(builder(), roots(&content), None, paused())
            .unwrap_or_else(|d| panic!("{d}"));
        reference.inject(InputEvent::GamepadAxis {
            axis: GamepadAxis::LeftStickX,
            value: 1.0,
        });
        reference.inject(InputEvent::GamepadButtonDown {
            button: GamepadButton::South,
        });
        assert_eq!(
            held,
            step_hash(&reference, 1),
            "the engine woke paused: only the stepped tick ran"
        );
        assert_eq!(reference.stop(), ExitCode::SUCCESS);
    }

    /// A sim that never returns to its command loop cannot hang a suspend: it reports `L3023` after
    /// the grace, and the host still stops cleanly once the sim is released.
    #[test]
    fn suspend_against_a_held_sim_reports_l3023() {
        use std::sync::atomic::AtomicBool;

        let content = content_root("held-sim");
        let hold = Arc::new(AtomicBool::new(true));
        let entered = Arc::new(AtomicBool::new(false));
        let held = builder().system("hold", {
            let (hold, entered) = (hold.clone(), entered.clone());
            move |_, _| {
                entered.store(true, Ordering::Release);
                while hold.load(Ordering::Acquire) {
                    std::thread::sleep(Duration::from_millis(1));
                }
            }
        });
        let embedded = Embedded::start(held, roots(&content), None, StartOptions::default())
            .unwrap_or_else(|d| panic!("{d}"));
        // The sim is inside a tick, so it cannot reach the command loop to confirm a pause.
        for _ in 0..6000 {
            if entered.load(Ordering::Acquire) {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(entered.load(Ordering::Acquire), "the sim never ticked");

        let (done_tx, done_rx) = crossbeam_channel::bounded(1);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                let _ = done_tx.send(embedded.suspend());
            });
            let outcome = done_rx.recv_timeout(Duration::from_secs(10));
            hold.store(false, Ordering::Release);
            let outcome = outcome.expect("suspend returned instead of hanging");
            let diagnostic = outcome.expect_err("a held sim cannot confirm");
            assert_eq!(diagnostic.code, code::PROTOCOL_SIM_STALLED);
        });
        assert_eq!(embedded.stop(), ExitCode::SUCCESS);
    }

    /// Input queued before the boot finishes is held in order and reaches the sim: the hash moves
    /// only when the events were injected.
    #[test]
    fn input_injected_before_the_boot_finishes_reaches_the_sim() {
        let content = content_root("inject");
        let driven = Embedded::start(builder(), roots(&content), None, paused())
            .unwrap_or_else(|d| panic!("{d}"));
        driven.inject(InputEvent::GamepadAxis {
            axis: GamepadAxis::LeftStickX,
            value: 1.0,
        });
        driven.inject(InputEvent::GamepadButtonDown {
            button: GamepadButton::South,
        });
        let driven_hash = step_hash(&driven, 10);
        assert_eq!(driven.stop(), ExitCode::SUCCESS);

        let idle = Embedded::start(builder(), roots(&content), None, paused())
            .unwrap_or_else(|d| panic!("{d}"));
        let idle_hash = step_hash(&idle, 10);
        assert_eq!(idle.stop(), ExitCode::SUCCESS);

        assert_ne!(
            driven_hash, idle_hash,
            "the injected pad input moved the world"
        );
    }

    #[test]
    fn a_builder_with_no_default_scene_is_l0019() {
        let content = content_root("no-scene");
        let diagnostic = Embedded::start(
            Engine::builder(),
            roots(&content),
            None,
            StartOptions::default(),
        )
        .err()
        .expect("nothing to host");
        assert_eq!(diagnostic.code, code::NO_DEFAULT_SCENE);
    }

    /// The device's boot path: a default scene the content root's manifest does not name is refused
    /// before anything is built.
    #[test]
    fn a_default_scene_the_manifest_does_not_name_is_refused() {
        let content = content_root("mismatch");
        std::fs::write(
            content.join("ludion.toml"),
            "name = \"g\"\ndefault_scene = \"scenes/other.yaml\"\n",
        )
        .unwrap();
        let diagnostic = Embedded::start(builder(), roots(&content), None, StartOptions::default())
            .err()
            .expect("the manifest names another scene");
        assert_eq!(diagnostic.code, code::DEFAULT_SCENE_MISMATCH);
    }

    /// The core injects through the same event shape the desktop window's builders produce: the
    /// wire form's field names and bit-exact analog value.
    #[test]
    fn an_input_event_serializes_to_the_window_builders_shape() {
        let axis = serde_json::to_value(InputEvent::GamepadAxis {
            axis: GamepadAxis::LeftStickX,
            value: 0.5,
        })
        .unwrap();
        assert_eq!(
            axis,
            serde_json::json!({"kind": "gamepad_axis", "axis": "left_stick_x", "value_bits": 0.5f32.to_bits()})
        );
        let button = serde_json::to_value(InputEvent::GamepadButtonDown {
            button: GamepadButton::South,
        })
        .unwrap();
        assert_eq!(
            button,
            serde_json::json!({"kind": "gamepad_button_down", "button": "south"})
        );
    }

    /// A prepared engine hosts through the same core `ludion serve` uses: the caller's armed recording
    /// is flushed by the stop, and replays to the hash the live sim reported.
    #[cfg(feature = "wire")]
    #[test]
    fn a_built_engine_hosts_and_flushes_its_own_recording() {
        let content = content_root("built");
        let replay = content.join("session.lrp");
        let scene = content.join("scenes/main.yaml");
        let mut engine = builder()
            .load_scene_file(&scene)
            .unwrap_or_else(|d| panic!("{d}"));
        engine
            .set_recording(std::fs::File::create(&replay).unwrap())
            .unwrap_or_else(|d| panic!("{d}"));

        let embedded = Embedded::start_from(
            Source::Built {
                engine,
                scene,
                record_path: Some(replay.clone()),
            },
            None,
            StartOptions {
                paused: true,
                listen: Some("127.0.0.1:0".into()),
                ..StartOptions::default()
            },
        )
        .unwrap_or_else(|d| panic!("{d}"));

        let live_hash = step_hash(&embedded, 3);
        assert_eq!(embedded.stop(), ExitCode::SUCCESS);

        let bytes = std::fs::read(&replay).expect("the recording reached disk on the join");
        let hashes = ludion_engine::replay_hashes_with(builder(), &bytes, content.join("scenes"))
            .expect("the flushed recording is a whole session");
        let (_, last_hash) = *hashes.last().expect("the step's ticks were recorded");
        assert_eq!(WireHash::from_u64(last_hash.as_u64()), live_hash);
    }

    /// A booted host arms the engine's render-fault channel: a fault the live loop absorbs reaches
    /// [`Embedded::render_fault`].
    #[cfg(feature = "wire")]
    #[test]
    fn a_booted_host_reports_a_render_fault_on_its_channel() {
        let embedded = start_faulted("faulted-channel");
        let fault = embedded
            .render_fault()
            .recv_timeout(std::time::Duration::from_secs(10))
            .expect("the fault reaches the host's channel");
        assert_eq!(fault.code, code::RENDER_DEVICE_LOST);
        embedded.stop();
    }

    /// A booted host arms the engine's pointer-lock channel: a game system's `lock()` reaches
    /// [`Embedded::cursor_lock_requests`].
    #[cfg(feature = "wire")]
    #[test]
    fn a_booted_host_delivers_a_pointer_lock_request_on_its_channel() {
        fn lock_it(world: &mut ludion_ecs::World, _ctx: &ludion_ecs::SystemCtx) {
            if let Some(lock) = world.resource_mut::<ludion_engine::CursorLock>() {
                lock.lock();
            }
        }
        let content = content_root("cursor-lock-channel");
        let scene = content.join("scenes/main.yaml");
        let engine = builder()
            .system("lock_it", lock_it)
            .load_scene_file(&scene)
            .unwrap_or_else(|d| panic!("{d}"));
        let embedded = Embedded::start_from(
            Source::Built {
                engine,
                scene,
                record_path: None,
            },
            None,
            StartOptions::default(),
        )
        .unwrap_or_else(|d| panic!("{d}"));
        let request = embedded
            .cursor_lock_requests()
            .recv_timeout(Duration::from_secs(10))
            .expect("the request reaches the host's channel");
        assert_eq!(request, CursorGrab::Locked);
        embedded.stop();
    }

    /// A recording that fails on a full disk makes the host's stop a failure, not a clean exit.
    #[cfg(feature = "wire")]
    #[test]
    fn stop_reports_a_recording_that_failed() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, Ordering};

        struct BreakableSink(Arc<AtomicBool>);
        impl std::io::Write for BreakableSink {
            fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
                if self.0.load(Ordering::SeqCst) {
                    return Err(std::io::Error::other("disk full"));
                }
                Ok(buf.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                if self.0.load(Ordering::SeqCst) {
                    return Err(std::io::Error::other("disk full"));
                }
                Ok(())
            }
        }

        let content = content_root("recording-fails");
        let scene = content.join("scenes/main.yaml");
        let mut engine = builder()
            .load_scene_file(&scene)
            .unwrap_or_else(|d| panic!("{d}"));
        let broken = Arc::new(AtomicBool::new(false));
        engine
            .set_recording(BreakableSink(broken.clone()))
            .expect("the recording arms");
        let embedded = Embedded::start_from(
            Source::Built {
                engine,
                scene,
                record_path: None,
            },
            None,
            paused(),
        )
        .unwrap_or_else(|d| panic!("{d}"));
        broken.store(true, Ordering::SeqCst);
        assert_eq!(embedded.stop(), ExitCode::FAILURE);
    }

    /// The headless host ends on a fatal render fault with a failure exit code.
    #[cfg(feature = "wire")]
    #[test]
    fn a_headless_host_ends_on_a_render_fault() {
        let embedded = start_faulted("faulted-host");
        let (tx, rx) = crossbeam_channel::bounded(1);
        std::thread::spawn(move || {
            let code = crate::host::host_until(
                embedded,
                crossbeam_channel::never(),
                crossbeam_channel::never(),
            );
            let _ = tx.send(code);
        });
        let code = rx
            .recv_timeout(std::time::Duration::from_secs(10))
            .expect("the host ends on the fault");
        assert_eq!(code, ExitCode::FAILURE);
    }

    /// A fault that waits when the loop ends on `engine.shutdown` does not turn the host's exit
    /// into a failure.
    #[cfg(feature = "wire")]
    #[test]
    fn a_fault_found_on_the_way_out_leaves_the_exit_code() {
        let content = content_root("fault-on-the-way-out");
        let scene = content.join("scenes/main.yaml");
        let mut engine = builder()
            .load_scene_file(&scene)
            .unwrap_or_else(|d| panic!("{d}"));
        engine.queue_render_fault(Diagnostic::new(code::RENDER_DEVICE_LOST, "test fault"));
        let (go, gate) = crossbeam_channel::bounded::<()>(0);
        let hooks = BootHooks {
            before_sim: Some(Box::new(move || {
                let _ = gate.recv();
            })),
            ..BootHooks::default()
        };
        let embedded = Embedded::start_from(
            Source::Built {
                engine,
                scene,
                record_path: None,
            },
            None,
            StartOptions {
                hooks,
                ..StartOptions::default()
            },
        )
        .unwrap_or_else(|d| panic!("{d}"));
        // Waits in the intake for the loop's first drain.
        let (shutdown, _reply) = StampedCommand::new(Command::EngineShutdown);
        embedded
            .intake
            .send(shutdown)
            .expect("the boot holds the intake");
        drop(go);
        assert_eq!(
            embedded.ended().recv_timeout(Duration::from_secs(10)),
            Err(crossbeam_channel::RecvTimeoutError::Disconnected)
        );
        assert!(
            embedded.render_fault().try_recv().is_err(),
            "the host was told"
        );
        let code = crate::host::host_until(
            embedded,
            crossbeam_channel::never(),
            crossbeam_channel::never(),
        );
        assert_eq!(code, ExitCode::SUCCESS);
    }

    /// A fatal render fault reaches stderr exactly once whatever the host does with the fault
    /// channel: one that never reads it (the public API has no way to), [`crate::host::host_until`]
    /// and a native host polling `ludion_ended`.
    #[cfg(feature = "wire")]
    #[test]
    fn a_fatal_render_fault_is_printed_once() {
        for host in ["public", "headless", "native"] {
            let mut child = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "embed::tests::faulted_host_child",
                    "--exact",
                    "--ignored",
                    "--nocapture",
                    "--test-threads=1",
                ])
                .env(FAULTED_CHILD, host)
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::piped())
                .spawn()
                .unwrap();
            let mut pipe = child.stderr.take().unwrap();
            let (tx, rx) = crossbeam_channel::bounded(1);
            std::thread::spawn(move || {
                let mut text = String::new();
                let _ = std::io::Read::read_to_string(&mut pipe, &mut text);
                let _ = tx.send(text);
            });
            let stderr = rx.recv_timeout(Duration::from_secs(60));
            // A child that has closed its stderr is exiting; one that has not is stuck.
            if stderr.is_err() {
                let _ = child.kill();
            }
            let status = child.wait().unwrap();
            let stderr = stderr.expect("the child ends");
            assert!(status.success(), "{host}: {stderr}");
            assert_eq!(
                stderr.matches("error[L2011]").count(),
                1,
                "{host}: {stderr}"
            );
        }
    }

    #[cfg(feature = "wire")]
    const FAULTED_CHILD: &str = "LUDION_FAULTED_HOST_CHILD";

    #[cfg(feature = "wire")]
    #[test]
    #[ignore = "the child process of `a_fatal_render_fault_is_printed_once`"]
    fn faulted_host_child() {
        let Ok(host) = std::env::var(FAULTED_CHILD) else {
            return;
        };
        let embedded = start_faulted(&format!("faulted-{host}-child"));
        match host.as_str() {
            "public" => {
                // Stops at once: the loop reports a waiting fault however soon the stop lands.
                assert_eq!(embedded.stop(), ExitCode::SUCCESS);
            }
            "headless" => {
                let code = crate::host::host_until(
                    embedded,
                    crossbeam_channel::never(),
                    crossbeam_channel::never(),
                );
                assert_eq!(code, ExitCode::FAILURE);
            }
            _ => crate::ffi::tests::poll_until_ended(embedded),
        }
    }

    #[cfg(feature = "wire")]
    const ORPHANED_CHILD: &str = "LUDION_ORPHANED_HOST_CHILD";
    #[cfg(feature = "wire")]
    const CHATTER: &str = "a new diagnostic on every tick";

    #[cfg(feature = "wire")]
    fn chatter(world: &mut ludion_ecs::World, ctx: &ludion_ecs::SystemCtx) {
        let tick = ctx.frame.as_u64().to_string();
        ludion_engine::diagnostics::report(world, code::PROFILE_SAVE_FAILED, tick, CHATTER);
    }

    /// A supervised host whose supervisor dies, all three of its streams closed, ends by itself,
    /// running, paused or in the middle of printing.
    // The wall clock only bounds and reports the test's waits.
    #[allow(clippy::disallowed_methods)]
    #[cfg(feature = "wire")]
    #[test]
    fn a_supervised_host_ends_when_its_supervisor_dies() {
        use std::io::{BufRead, BufReader};
        use std::process::Stdio;
        use std::time::Instant;

        for case in ["running", "paused", "printing"] {
            let mut child = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "embed::tests::orphaned_host_child",
                    "--exact",
                    "--ignored",
                    "--nocapture",
                    "--test-threads=1",
                ])
                .env(ORPHANED_CHILD, case)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap();
            let stdin = child.stdin.take().unwrap();
            let mut stdout = BufReader::new(child.stdout.take().unwrap()).lines();
            let mut stderr = BufReader::new(child.stderr.take().unwrap()).lines();
            let (up_tx, up) = crossbeam_channel::bounded(1);
            // Owns the read ends and drops them once the host is up.
            let reader = std::thread::spawn(move || {
                let listening = stdout
                    .by_ref()
                    .map_while(Result::ok)
                    .any(|line| line.contains("listening on"));
                let printing = case != "printing"
                    || stderr
                        .by_ref()
                        .map_while(Result::ok)
                        .filter(|line| line.contains(CHATTER))
                        .nth(20)
                        .is_some();
                drop((stdout, stderr));
                let _ = up_tx.send(listening && printing);
            });
            let came_up = up.recv_timeout(Duration::from_secs(60));
            if came_up != Ok(true) {
                let _ = child.kill();
                let _ = child.wait();
                panic!("{case}: the host did not come up: {came_up:?}");
            }
            reader.join().unwrap();

            drop(stdin);
            let closed = Instant::now();
            let status = loop {
                if let Some(status) = child.try_wait().unwrap() {
                    break status;
                }
                if closed.elapsed() > Duration::from_secs(10) {
                    let _ = child.kill();
                    let _ = child.wait();
                    panic!("{case}: the host was still running after 10 s");
                }
                std::thread::sleep(Duration::from_millis(5));
            };
            eprintln!("{case}: the host ended after {:?}", closed.elapsed());
            assert_eq!(status.code(), Some(0), "{case}");
        }
    }

    #[cfg(feature = "wire")]
    #[test]
    #[ignore = "the child process of `a_supervised_host_ends_when_its_supervisor_dies`"]
    fn orphaned_host_child() {
        let Ok(case) = std::env::var(ORPHANED_CHILD) else {
            return;
        };
        let content = content_root(&format!("orphaned-{case}"));
        let scene = content.join("scenes/main.yaml");
        let builder = if case == "printing" {
            builder().system("chatter", chatter)
        } else {
            builder()
        };
        let engine = builder
            .load_scene_file(&scene)
            .unwrap_or_else(|d| panic!("{d}"));
        let embedded = Embedded::start_from(
            Source::Built {
                engine,
                scene,
                record_path: None,
            },
            None,
            StartOptions {
                paused: case == "paused",
                listen: Some("127.0.0.1:0".to_string()),
                ..StartOptions::default()
            },
        )
        .unwrap_or_else(|d| panic!("{d}"));
        let code = crate::host::host_until(
            embedded,
            crossbeam_channel::never(),
            crate::host::stdin_closed(),
        );
        // Not through the test harness, whose own output has no reader by now.
        std::process::exit(if code == ExitCode::SUCCESS { 0 } else { 1 });
    }

    /// `StartOptions::scene` stands in for the builder's default scene, resolved against the content
    /// root, so a game with none still hosts what `--scene` names.
    #[test]
    fn a_named_scene_hosts_a_builder_with_no_default() {
        let content = content_root("scene-override");
        let embedded = Embedded::start(
            builder_without_default_scene(),
            roots(&content),
            None,
            StartOptions {
                paused: true,
                scene: Some("scenes/main.yaml".into()),
                ..StartOptions::default()
            },
        )
        .unwrap_or_else(|d| panic!("{d}"));

        assert_eq!(embedded.scene(), content.join("scenes/main.yaml"));
        step_hash(&embedded, 1);
        assert_eq!(embedded.stop(), ExitCode::SUCCESS);
    }

    fn host_with(content: &Path, restore: Option<PathBuf>) -> Embedded {
        Embedded::start(
            builder(),
            roots(content),
            None,
            StartOptions {
                restore,
                ..paused()
            },
        )
        .unwrap_or_else(|d| panic!("{d}"))
    }

    /// Sets `Mover.x` on the scene's one mover.
    fn set_mover_x(embedded: &Embedded, x: f32) {
        let ResponseBody::QueryResult { entities } = embedded
            .request(Command::QueryEntities(QueryEntitiesParams {
                filter: vec!["Mover".into()],
                include: vec![],
                world: false,
                entities: None,
            }))
            .expect("the query is answered")
        else {
            panic!("query.entities replies QueryResult");
        };
        embedded
            .request(Command::ComponentSet(ComponentSetParams {
                entity: entities[0].entity,
                component: "Mover".into(),
                value: serde_json::json!({ "x": x }),
            }))
            .expect("the mover takes the value");
    }

    /// `--restore` boots from the file and never reads the scene: the restored host continues to the
    /// hash the uninterrupted run reached, with `scenes/main.yaml` replaced by text that cannot parse.
    #[test]
    fn a_restore_boot_continues_the_run_without_reading_the_scene() {
        let content = content_root("restore-boot");

        let reference = host_with(&content, None);
        set_mover_x(&reference, 3.5);
        step_hash(&reference, 3);
        let ResponseBody::Snapshot { snapshot } = reference
            .request(Command::EngineSnapshot)
            .expect("the snapshot is taken")
        else {
            panic!("engine.snapshot replies Snapshot");
        };
        let continued = step_hash(&reference, 4);
        assert_eq!(reference.stop(), ExitCode::SUCCESS);

        let fresh = host_with(&content, None);
        let fresh_hash = step_hash(&fresh, 7);
        assert_eq!(fresh.stop(), ExitCode::SUCCESS);
        assert_ne!(
            continued, fresh_hash,
            "the snapshot carries state the scene does not, so the comparison discriminates"
        );

        let file = content.join("snapshot.json");
        std::fs::write(&file, serde_json::to_string(&snapshot).unwrap()).unwrap();
        std::fs::write(content.join("scenes/main.yaml"), "format: [unclosed").unwrap();

        let restored = host_with(&content, Some(file));
        assert_eq!(step_hash(&restored, 4), continued);
        assert_eq!(restored.stop(), ExitCode::SUCCESS);
    }

    /// A `--restore` boot with the dev-session sidecar adopts `scene.save`'s conflict bases; without
    /// it (or with a file from another frame) the first save over an existing file asks.
    #[test]
    fn a_restore_boot_adopts_the_dev_session_when_its_frame_matches() {
        use ludion_protocol::command::SceneSaveParams;

        let content = content_root("restore-session");
        let scene = content.join("scenes/main.yaml");
        // Bytes the canonical writer would not reproduce, so a save is only safe against a base.
        let hand = format!("# hand note\n{}", std::fs::read_to_string(&scene).unwrap());
        std::fs::write(&scene, &hand).unwrap();
        let session = content.join("session.json");
        let boot = |restore: Option<&Path>, session: Option<&Path>| {
            crate::prepare_game_engine(
                builder(),
                &scene,
                restore,
                session,
                QualitySetting::full(),
                false,
                StartOptions::default().live_textures(),
                StartOptions::default().live_probes(),
                None,
            )
            .unwrap_or_else(|_| panic!("the engine boots"))
        };
        let save = |engine: &mut ludion_engine::Engine| {
            engine.execute(Command::SceneSave(SceneSaveParams {
                path: "main.yaml".into(),
                force: false,
            }))
        };

        let mut first = boot(None, Some(&session));
        first
            .execute(Command::SceneLoad(
                ludion_protocol::command::SceneLoadParams {
                    path: "main.yaml".into(),
                },
            ))
            .expect("the scene loads");
        let ResponseBody::Snapshot { snapshot } = first
            .execute(Command::EngineSnapshot)
            .expect("the snapshot is taken")
            .body
        else {
            panic!("engine.snapshot replies Snapshot");
        };
        let file = content.join("snapshot.json");
        std::fs::write(&file, serde_json::to_string(&snapshot).unwrap()).unwrap();

        let mut adopted = boot(Some(&file), Some(&session));
        save(&mut adopted).expect("the adopted base is the text on disk");
        std::fs::write(&scene, &hand).unwrap();

        let mut plain = boot(Some(&file), None);
        let refused = save(&mut plain).expect_err("no sidecar, no base");
        assert_eq!(refused.code, code::SCENE_SAVE_CONFLICT);
    }

    /// `restore` with `record` is refused before any file is touched: the recording the caller
    /// already has stays byte-identical.
    #[test]
    fn restore_with_record_is_refused_before_any_file_is_created() {
        let content = content_root("restore-record");
        let record = content.join("s.lrp");
        std::fs::write(&record, b"keep me").unwrap();

        let refused = Embedded::start(
            builder(),
            roots(&content),
            None,
            StartOptions {
                restore: Some(content.join("snap.json")),
                record: Some(record.clone()),
                ..paused()
            },
        );
        let diagnostic = refused.err().expect("restore with record is refused");
        assert_eq!(diagnostic.code, code::RECORDING_ARM_REFUSED);
        assert_eq!(std::fs::read(&record).unwrap(), b"keep me");
    }

    /// A restore that fails — a refused snapshot, a missing file — still brings the host up, on the
    /// scene's fresh world.
    #[test]
    fn a_failed_restore_boot_falls_back_to_the_scene() {
        let content = content_root("restore-fallback");
        let fresh = host_with(&content, None);
        let fresh_hash = step_hash(&fresh, 1);
        assert_eq!(fresh.stop(), ExitCode::SUCCESS);

        let refused = content.join("refused.json");
        std::fs::write(&refused, r#"{"format": 999}"#).unwrap();
        for file in [refused, content.join("missing.json")] {
            let host = host_with(&content, Some(file));
            assert_eq!(step_hash(&host, 1), fresh_hash);
            assert_eq!(host.stop(), ExitCode::SUCCESS);
        }
    }

    /// A host with a listener forwards the core's intake into its server: a command through the
    /// core is answered, and stop shuts the server down cleanly.
    #[cfg(feature = "wire")]
    #[test]
    fn a_listener_host_answers_commands_and_stops_cleanly() {
        let content = content_root("listener");
        let embedded = Embedded::start(
            builder(),
            roots(&content),
            None,
            StartOptions {
                paused: true,
                listen: Some("127.0.0.1:0".into()),
                ..StartOptions::default()
            },
        )
        .unwrap_or_else(|d| panic!("{d}"));

        embedded.suspend().expect("the server's sim thread answers");
        embedded.resume().expect("and again");
        assert_eq!(embedded.stop(), ExitCode::SUCCESS);
    }

    #[test]
    fn the_safe_area_chooses_720_high_never_narrower_than_16_9() {
        assert_eq!(safe_render_extent(2250, 1170), (1385, 720), "iPhone 13");
        assert_eq!(safe_render_extent(2388, 1668), (1280, 720), "iPad Pro");
        assert_eq!(safe_render_extent(1920, 1080), (1280, 720), "exactly 16:9");
        assert_eq!(safe_render_extent(0, 0), (1280, 720));
        assert_eq!(safe_render_extent(100, 0), (1280, 720));
        assert_eq!(safe_render_extent(u32::MAX, 1).1, 720, "no overflow");
        assert_eq!(
            safe_render_extent(u32::MAX, 1),
            (ludion_engine::MAX_RENDER_WIDTH, 720),
            "a thin safe rect is clamped to the widest extent a host may ask for",
        );
    }

    fn iphone_safe_rect() -> HostRect {
        HostRect {
            x: 141,
            y: 0,
            width: 2250,
            height: 1170,
        }
    }

    fn render_extent(embedded: &Embedded) -> (u32, u32) {
        let ResponseBody::RenderSize { width, height } = embedded
            .request(Command::RenderSize(RenderSizeParams::default()))
            .expect("the sim thread answers the query")
        else {
            panic!("render.size replies RenderSize");
        };
        (width, height)
    }

    /// A host's safe area chooses the render extent when nothing names one; an explicit extent wins.
    #[test]
    fn a_safe_rect_derives_the_render_extent_unless_one_is_named() {
        let content = content_root("safe-extent");
        let derived = Embedded::start(
            builder(),
            roots(&content),
            None,
            StartOptions {
                safe_rect: Some(iphone_safe_rect()),
                ..paused()
            },
        )
        .unwrap_or_else(|d| panic!("{d}"));
        assert_eq!(render_extent(&derived), (1385, 720));
        assert_eq!(derived.stop(), ExitCode::SUCCESS);

        let named = Embedded::start(
            builder(),
            roots(&content),
            None,
            StartOptions {
                safe_rect: Some(iphone_safe_rect()),
                render_size: Some("960x540".into()),
                ..paused()
            },
        )
        .unwrap_or_else(|d| panic!("{d}"));
        assert_eq!(render_extent(&named), (960, 540));
        assert_eq!(named.stop(), ExitCode::SUCCESS);
    }

    /// A rotation that changes the safe area's aspect moves a derived extent through `render.size`;
    /// a named extent never moves.
    #[test]
    fn a_resize_follows_a_derived_extent_and_leaves_a_named_one() {
        let content = content_root("safe-resize");
        let derived = Embedded::start(
            builder(),
            roots(&content),
            None,
            StartOptions {
                safe_rect: Some(iphone_safe_rect()),
                ..paused()
            },
        )
        .unwrap_or_else(|d| panic!("{d}"));
        let square = HostRect {
            x: 0,
            y: 0,
            width: 2000,
            height: 1000,
        };
        derived.resize(2000, 1000, Some(square));
        assert_eq!(render_extent(&derived), (1440, 720));
        assert_eq!(derived.stop(), ExitCode::SUCCESS);

        let named = Embedded::start(
            builder(),
            roots(&content),
            None,
            StartOptions {
                safe_rect: Some(iphone_safe_rect()),
                render_size: Some("960x540".into()),
                ..paused()
            },
        )
        .unwrap_or_else(|d| panic!("{d}"));
        named.resize(2000, 1000, Some(square));
        assert_eq!(render_extent(&named), (960, 540));
        assert_eq!(named.stop(), ExitCode::SUCCESS);

        // The builder's own call names an extent too, and beats the safe rect.
        let pinned = Embedded::start(
            builder().render_size(960, 540),
            roots(&content),
            None,
            StartOptions {
                safe_rect: Some(iphone_safe_rect()),
                ..paused()
            },
        )
        .unwrap_or_else(|d| panic!("{d}"));
        pinned.resize(2000, 1000, Some(square));
        assert_eq!(render_extent(&pinned), (960, 540));
        assert_eq!(pinned.stop(), ExitCode::SUCCESS);
    }

    #[test]
    fn the_window_rule_keeps_the_window_height_and_the_16_9_floor() {
        assert_eq!(window_render_extent(2560, 1440), Some((2560, 1440)));
        assert_eq!(
            window_render_extent(3024, 1964),
            Some((3492, 1964)),
            "a taller-than-16:9 window floors at 16:9 and letterboxes"
        );
        assert_eq!(
            window_render_extent(5120, 1440),
            Some((5120, 1440)),
            "ultrawide"
        );
        assert_eq!(window_render_extent(1920, 1200), Some((2133, 1200)));
        assert_eq!(
            window_render_extent(10000, 5000),
            Some((
                ludion_engine::MAX_RENDER_WIDTH,
                ludion_engine::MAX_RENDER_HEIGHT
            )),
            "both caps"
        );
        assert_eq!(window_render_extent(0, 700), None);
        assert_eq!(window_render_extent(700, 0), None);
        assert_eq!(window_render_extent(1, 1), Some((2, 1)));
    }

    fn windowed(content: &Path, builder: EngineBuilder, render_size: Option<&str>) -> Embedded {
        Embedded::start(
            builder,
            roots(content),
            None,
            StartOptions {
                follow_surface: true,
                size: Some((2560, 1440)),
                render_size: render_size.map(Into::into),
                ..paused()
            },
        )
        .unwrap_or_else(|d| panic!("{d}"))
    }

    /// A following window chooses the render extent when nothing names one; the option, the
    /// environment and the builder's own call all count as naming it.
    #[test]
    fn a_window_derives_the_render_extent_unless_one_is_named() {
        let content = content_root("window-extent");
        let derived = windowed(&content, builder(), None);
        assert_eq!(render_extent(&derived), (2560, 1440));
        assert_eq!(derived.stop(), ExitCode::SUCCESS);

        let option = windowed(&content, builder(), Some("960x540"));
        assert_eq!(render_extent(&option), (960, 540));
        assert_eq!(option.stop(), ExitCode::SUCCESS);

        let call = windowed(&content, builder().render_size(960, 540), None);
        assert_eq!(render_extent(&call), (960, 540));
        assert_eq!(call.stop(), ExitCode::SUCCESS);

        let today = Embedded::start(
            builder(),
            roots(&content),
            None,
            StartOptions {
                size: Some((2560, 1440)),
                ..paused()
            },
        )
        .unwrap_or_else(|d| panic!("{d}"));
        assert_eq!(render_extent(&today), (1280, 720), "no follow, no change");
        assert_eq!(today.stop(), ExitCode::SUCCESS);
    }

    /// `follow_surface` moves a derived extent, ignores a minimize, and never moves a named one; a
    /// plain `resize` alone never does.
    #[test]
    fn follow_surface_moves_a_derived_extent_and_leaves_a_named_one() {
        let content = content_root("window-follow");
        let derived = windowed(&content, builder(), None);
        derived.resize(1920, 1200, None);
        assert_eq!(
            render_extent(&derived),
            (2560, 1440),
            "resize alone never moves it"
        );
        derived.follow_surface(1920, 1200);
        assert_eq!(render_extent(&derived), (2133, 1200));
        derived.follow_surface(0, 0);
        assert_eq!(
            render_extent(&derived),
            (2133, 1200),
            "a minimize leaves it"
        );
        assert_eq!(derived.stop(), ExitCode::SUCCESS);

        for named in [
            windowed(&content, builder(), Some("960x540")),
            windowed(&content, builder().render_size(960, 540), None),
        ] {
            named.follow_surface(1920, 1200);
            assert_eq!(render_extent(&named), (960, 540));
            assert_eq!(named.stop(), ExitCode::SUCCESS);
        }
    }

    /// The live hash after `ticks` cumulative stepped ticks equals the replay's hash at frame
    /// `ticks - 1` (the last tick's own frame),
    /// and the live hashes differ from one another, so a match by frame is not a match by accident.
    fn assert_replays_to(
        hashes: &[(crate::prelude::FrameIndex, crate::prelude::WorldHash)],
        live: &[(u64, WireHash)],
    ) {
        for (i, (ticks, hash)) in live.iter().enumerate() {
            let replayed = hashes
                .iter()
                .find(|(frame, _)| frame.as_u64() + 1 == *ticks)
                .unwrap_or_else(|| panic!("the replay has a hash at frame {ticks}"));
            assert_eq!(
                WireHash::from_u64(replayed.1.as_u64()),
                *hash,
                "the replay hash at frame {ticks} is the live one"
            );
            assert!(
                live[..i].iter().all(|(_, earlier)| earlier != hash),
                "the live hashes differ frame to frame"
            );
        }
    }

    /// A recording keeps the default extent while the window resizes, and replays to the live hashes.
    #[test]
    fn a_recording_pins_the_default_extent_while_the_window_resizes() {
        let content = content_root("window-record");
        let replay = content.join("session.lrp");
        let embedded = Embedded::start(
            builder(),
            roots(&content),
            None,
            StartOptions {
                follow_surface: true,
                size: Some((2560, 1440)),
                record: Some(replay.clone()),
                ..paused()
            },
        )
        .unwrap_or_else(|d| panic!("{d}"));
        assert_eq!(render_extent(&embedded), (1280, 720));
        let mut live = vec![(2, step_hash(&embedded, 2))];
        embedded.follow_surface(3024, 1964);
        embedded.resize(3024, 1964, None);
        set_mover_x(&embedded, 4.0);
        live.push((4, step_hash(&embedded, 2)));
        embedded.follow_surface(5120, 1440);
        set_mover_x(&embedded, 6.0);
        live.push((6, step_hash(&embedded, 2)));
        assert_eq!(render_extent(&embedded), (1280, 720));
        assert_eq!(embedded.stop(), ExitCode::SUCCESS);

        let bytes = std::fs::read(&replay).expect("the recording reached disk");
        let hashes = ludion_engine::replay_hashes_with(builder(), &bytes, content.join("scenes"))
            .expect("the flushed recording is a whole session");
        assert_replays_to(&hashes, &live);
    }

    /// A session whose extent moves replays to the same hashes, with the extent coming from the
    /// recorded `render.size` alone.
    #[test]
    fn a_recording_made_while_the_extent_moves_replays_to_the_same_hashes() {
        let content = content_root("safe-record");
        let replay = content.join("session.lrp");
        let embedded = Embedded::start(
            builder(),
            roots(&content),
            None,
            StartOptions {
                safe_rect: Some(iphone_safe_rect()),
                record: Some(replay.clone()),
                ..paused()
            },
        )
        .unwrap_or_else(|d| panic!("{d}"));
        let square = HostRect {
            x: 0,
            y: 0,
            width: 2000,
            height: 1000,
        };
        let mut live = vec![(2, step_hash(&embedded, 2))];
        embedded.resize(2000, 1000, Some(square));
        set_mover_x(&embedded, 4.0);
        live.push((4, step_hash(&embedded, 2)));
        assert_eq!(render_extent(&embedded), (1440, 720));
        embedded.resize(2391, 1170, Some(iphone_safe_rect()));
        set_mover_x(&embedded, 6.0);
        live.push((6, step_hash(&embedded, 2)));
        assert_eq!(embedded.stop(), ExitCode::SUCCESS);

        let bytes = std::fs::read(&replay).expect("the recording reached disk");
        let hashes = ludion_engine::replay_hashes_with(builder(), &bytes, content.join("scenes"))
            .expect("the flushed recording is a whole session");
        assert_replays_to(&hashes, &live);
        let mut extents = Vec::new();
        let engine =
            ludion_engine::replay_with(builder(), &bytes, content.join("scenes"), |engine, _| {
                extents.push(engine.render_size());
                Ok(std::ops::ControlFlow::Continue(()))
            })
            .expect("the recording drives to its end");
        assert!(
            extents.contains(&(1440, 720)),
            "the replay passes through the recorded render.size"
        );
        assert_eq!(
            extents.first(),
            Some(&(1385, 720)),
            "the header's start extent"
        );
        assert_eq!(engine.render_size(), (1385, 720));
    }

    #[cfg(feature = "wire")]
    fn with_argv(content: &Path, argv: &[&str]) -> Embedded {
        Embedded::start(
            builder(),
            roots(content),
            None,
            StartOptions {
                argv: Some(argv.iter().map(|arg| (*arg).to_string()).collect()),
                ..paused()
            },
        )
        .unwrap_or_else(|d| panic!("{d}"))
    }

    /// The process argv names `--replay-verify`: the boot thread runs it against the roots in place
    /// of hosting — no host is left running — and its verdict is the stop code.
    #[cfg(feature = "wire")]
    #[test]
    fn an_argv_replay_verify_runs_on_the_boot_thread_against_the_roots() {
        let content = content_root("argv-verify");
        let replay = content.join("session.lrp");
        let recorded = Embedded::start(
            builder(),
            roots(&content),
            None,
            StartOptions {
                record: Some(replay.clone()),
                ..paused()
            },
        )
        .unwrap_or_else(|d| panic!("{d}"));
        step_hash(&recorded, 3);
        assert_eq!(recorded.stop(), ExitCode::SUCCESS);

        let verified = with_argv(&content, &["game", "--replay-verify", "session.lrp"]);
        assert_eq!(
            verified.ended().recv_timeout(Duration::from_secs(30)),
            Err(crossbeam_channel::RecvTimeoutError::Disconnected),
            "the mode ran and no host was started"
        );
        assert_eq!(verified.stop(), ExitCode::SUCCESS);

        let missing = with_argv(&content, &["game", "--replay-verify", "missing.lrp"]);
        // Waited for, so that a loaded box does not turn the verdict into a stop given up on.
        assert_eq!(
            missing.ended().recv_timeout(Duration::from_secs(30)),
            Err(crossbeam_channel::RecvTimeoutError::Disconnected)
        );
        assert_eq!(missing.stop(), ExitCode::FAILURE, "a failing mode fails");
    }

    /// Arguments that are not `run`'s (Xcode's launch arguments) are ignored: the engine hosts.
    #[cfg(feature = "wire")]
    #[test]
    fn foreign_argv_hosts() {
        let content = content_root("argv-foreign");
        let embedded = with_argv(&content, &["game", "-NSDocumentRevisionsDebugMode", "YES"]);
        step_hash(&embedded, 1);
        assert_eq!(embedded.stop(), ExitCode::SUCCESS);
    }

    /// How long a test waits for something that must happen before it calls it a hang.
    #[cfg(feature = "wire")]
    const HANG: Duration = Duration::from_secs(60);

    /// `builder` with a boot that stays in its load until the sender is dropped, and the
    /// receiver that reports the boot got there.
    #[cfg(feature = "wire")]
    fn held(builder: EngineBuilder) -> (EngineBuilder, Sender<()>, Receiver<()>) {
        let (release, gate) = bounded::<()>(0);
        let (there, reached) = bounded::<()>(1);
        let held = builder.components(move |_| {
            let _ = there.send(());
            let _ = gate.recv();
            Ok(())
        });
        (held, release, reached)
    }

    #[cfg(feature = "wire")]
    fn listening(hooks: BootHooks) -> StartOptions {
        StartOptions {
            listen: Some("127.0.0.1:0".into()),
            hooks,
            ..StartOptions::default()
        }
    }

    #[cfg(feature = "wire")]
    fn host(content: &Path, builder: EngineBuilder, options: StartOptions) -> Embedded {
        Embedded::start(builder, roots(content), None, options).unwrap_or_else(|d| panic!("{d}"))
    }

    /// Every file of the save folder, by name.
    #[cfg(feature = "wire")]
    fn saved(content: &Path) -> Vec<(String, Vec<u8>)> {
        let mut files: Vec<_> = std::fs::read_dir(content.join("save-root/save"))
            .expect("the save folder")
            .map(|entry| {
                let entry = entry.unwrap();
                let name = entry.file_name().to_string_lossy().into_owned();
                (name, std::fs::read(entry.path()).unwrap())
            })
            .collect();
        files.sort();
        files
    }

    /// A content root holding a run the player suspended.
    #[cfg(feature = "wire")]
    fn suspended_run(name: &str) -> PathBuf {
        let content = content_root(name);
        let saver = builder().run_save().system("suspend", |world, _| {
            if let Some(run) = world.resource_mut::<RunSave>()
                && run.pending().is_none()
            {
                run.suspend();
            }
        });
        let saver = host(&content, saver, paused());
        step_hash(&saver, 1);
        assert_eq!(saver.stop(), ExitCode::SUCCESS);
        assert_eq!(saved(&content).len(), 1, "a run was suspended");
        content
    }

    /// Stops `host` on a thread of its own, so a stop that hangs fails the test instead.
    #[cfg(feature = "wire")]
    #[allow(clippy::disallowed_methods)]
    fn stopping(host: Embedded) -> Receiver<(Result<ExitCode, Diagnostic>, Duration)> {
        let (done, answer) = bounded(1);
        std::thread::spawn(move || {
            let asked = Instant::now();
            let ended = host.stop_and_wait();
            let _ = done.send((ended, asked.elapsed()));
        });
        answer
    }

    #[cfg(feature = "wire")]
    fn wait_for_the_end(ended: &Receiver<()>) {
        assert_eq!(
            ended.recv_timeout(HANG),
            Err(RecvTimeoutError::Disconnected),
            "the boot thread did not end"
        );
    }

    /// A stop that comes while the host still loads: how long it takes, what it says, and what it
    /// leaves of a suspended run.
    #[cfg(feature = "wire")]
    mod bounded_stop {
        use super::*;
        use crossbeam_channel::{bounded, unbounded};
        use ludion_engine::RunSave;
        use ludion_engine::live::Activity;
        use std::sync::atomic::AtomicUsize;

        /// The longest a stop of a loading host may take: well past its limit, well short of a hang.
        const WATCHDOG: Duration = SIM_STOP_GRACE.saturating_add(Duration::from_secs(30));

        /// The game that takes the suspended run up in its first tick, counting its ticks.
        fn resuming() -> (EngineBuilder, Arc<AtomicUsize>, Receiver<()>) {
            let ticks = Arc::new(AtomicUsize::new(0));
            let (ticked, first_tick) = unbounded::<()>();
            let count = ticks.clone();
            let game = builder().run_save().system("resume", move |world, _| {
                count.fetch_add(1, Ordering::SeqCst);
                let _ = ticked.send(());
                if let Some(run) = world.resource_mut::<RunSave>()
                    && run.pending().is_some()
                {
                    run.resume();
                }
            });
            (game, ticks, first_tick)
        }

        /// Records that the listener was bound, then holds its thread until the first tick ran or
        /// the engine is gone, so a sim that was going to tick has ticked.
        fn watch_bind(first_tick: Receiver<()>) -> (BootHooks, Arc<AtomicBool>) {
            let bound = Arc::new(AtomicBool::new(false));
            let flag = bound.clone();
            let hooks = BootHooks {
                after_bind: Some(Box::new(move |engine_gone| {
                    flag.store(true, Ordering::SeqCst);
                    crossbeam_channel::select! {
                        recv(first_tick) -> _ => {}
                        recv(engine_gone) -> _ => {}
                        default(HANG) => {}
                    }
                })),
                ..BootHooks::default()
            };
            (hooks, bound)
        }

        /// The host gave up on a load, and says so.
        fn assert_gave_up_booting(ended: Result<ExitCode, Diagnostic>) {
            let stuck = ended.expect_err("the stop gave up");
            assert_eq!(stuck.code, code::SIM_THREAD_STUCK);
            assert!(stuck.message.contains("still booting"), "{}", stuck.message);
        }

        /// The control for the tests below: nobody stops this host, and it takes the run.
        #[test]
        fn the_resuming_game_takes_the_run_when_nothing_stops_it() {
            for listen in [true, false] {
                let content = suspended_run(&format!("stop-control-{listen}"));
                let (game, _, ticked) = resuming();
                let options = if listen {
                    listening(BootHooks::default())
                } else {
                    StartOptions::default()
                };
                let host = host(&content, game, options);
                for _ in 0..2 {
                    ticked.recv_timeout(HANG).expect("a tick");
                }
                assert_eq!(saved(&content), [], "listen {listen}");
                assert_eq!(host.stop(), ExitCode::SUCCESS);
            }
        }

        fn a_held_boot_fails_the_stop_in_time(options: StartOptions, name: &str) {
            let content = content_root(name);
            let (game, release, reached) = held(builder());
            let host = host(&content, game, options);
            reached.recv_timeout(HANG).expect("the boot is loading");
            let ended = host.ended();
            let answer = stopping(host).recv_timeout(WATCHDOG);
            drop(release);
            wait_for_the_end(&ended);
            let (stopped, took) = answer.expect("stop hung for as long as the load did");
            eprintln!("{name}: {stopped:?} after {took:?}");
            assert_gave_up_booting(stopped);
            assert!(took >= SIM_STOP_GRACE, "gave up early: {took:?}");
        }

        #[test]
        fn a_listener_host_stopped_in_a_held_boot_fails_in_time() {
            a_held_boot_fails_the_stop_in_time(listening(BootHooks::default()), "stop-held-wire");
        }

        #[test]
        fn a_host_without_a_listener_stopped_in_a_held_boot_fails_in_time() {
            a_held_boot_fails_the_stop_in_time(StartOptions::default(), "stop-held-loop");
        }

        #[test]
        fn a_stop_that_gives_up_on_a_load_says_what_was_loading() {
            for (argv, doing) in [
                (None, Activity::Booting),
                (Some(["game", "--check-scene"]), Activity::ArgvMode),
            ] {
                for listen in [true, false] {
                    let content = content_root(&format!("stop-doing-{listen}"));
                    let (game, release, reached) = held(builder());
                    let mut options = if listen {
                        listening(BootHooks::default())
                    } else {
                        StartOptions::default()
                    };
                    options.argv = argv.map(|argv| argv.map(str::to_string).to_vec());
                    let host = host(&content, game, options);
                    reached.recv_timeout(HANG).expect("the boot is loading");
                    host.request_stop(StopReason::Person);
                    assert_eq!(host.stopper.signal().activity(), doing, "listen {listen}");
                    let ended = host.ended();
                    drop(release);
                    wait_for_the_end(&ended);
                }
            }
        }

        /// Whether [`join_boot`] sees the end of a thread that is running after `boot` and ends
        /// `teardown` later.
        fn joins(
            boot: Duration,
            teardown: Duration,
            limit: Duration,
            running_limit: Option<Duration>,
        ) -> bool {
            let (signal, _receiver) = ludion_engine::live::shutdown_channel();
            let running = Arc::new(AtomicBool::new(false));
            let flag = running.clone();
            let thread = std::thread::spawn(move || {
                let _ = crossbeam_channel::after(boot).recv();
                flag.store(true, Ordering::Release);
                let _ = crossbeam_channel::after(teardown).recv();
            });
            join_boot(thread, &running, limit, running_limit, &signal).is_ok()
        }

        #[test]
        fn only_a_listener_host_is_given_longer_once_it_runs() {
            let (listener, _) = stop_pair(&listening(BootHooks::default()));
            assert_eq!(listener.running_limit(), Some(host::LISTENER_STOP_LIMIT));
            let (sim, _) = stop_pair(&StartOptions::default());
            assert_eq!(sim.running_limit(), None);
        }

        /// The thread outlasts both the first limit and the longer one counted from the call, and
        /// ends well inside the longer one counted from when it was seen running.
        #[test]
        fn a_host_seen_running_while_stop_waits_gets_the_longer_limit_from_then() {
            let ms = Duration::from_millis;
            assert!(joins(ms(2000), ms(4500), ms(4000), Some(ms(6000))));
            assert!(!joins(Duration::ZERO, HANG, ms(300), None));
        }

        /// A host that has given up on a load, or dropped it, may be replaced by one that records
        /// to the same path.
        fn a_given_up_load_leaves_the_recording(listen: bool, dropped: bool) {
            let content = content_root(&format!("stop-record-{listen}-{dropped}"));
            let replay = content.join("session.lrp");
            let recording = |hooks: BootHooks| StartOptions {
                listen: listen.then(|| "127.0.0.1:0".to_string()),
                record: Some(replay.clone()),
                paused: true,
                hooks,
                ..StartOptions::default()
            };
            let first = host(&content, builder(), recording(BootHooks::default()));
            step_hash(&first, 3);
            assert_eq!(first.stop(), ExitCode::SUCCESS);
            let finished = std::fs::read(&replay).expect("a finished recording");

            let (game, release, reached) = held(builder());
            let late = host(&content, game, recording(BootHooks::default()));
            reached.recv_timeout(HANG).expect("the boot is loading");
            let ended = late.ended();
            let late = if dropped {
                drop(late);
                None
            } else {
                late.request_stop(StopReason::Person);
                Some(late)
            };
            drop(release);
            wait_for_the_end(&ended);
            let now = std::fs::read(&replay).expect("the recording is still there");
            assert!(
                now == finished,
                "the recording went from {} to {} bytes",
                finished.len(),
                now.len()
            );
            if let Some(late) = late {
                assert_eq!(late.stop(), ExitCode::SUCCESS);
            }
        }

        #[test]
        fn a_load_a_listener_host_was_stopped_in_leaves_the_recording() {
            a_given_up_load_leaves_the_recording(true, false);
        }

        #[test]
        fn a_load_a_host_without_a_listener_was_stopped_in_leaves_the_recording() {
            a_given_up_load_leaves_the_recording(false, false);
        }

        #[test]
        fn a_load_a_listener_host_was_dropped_in_leaves_the_recording() {
            a_given_up_load_leaves_the_recording(true, true);
        }

        #[test]
        fn a_load_a_host_without_a_listener_was_dropped_in_leaves_the_recording() {
            a_given_up_load_leaves_the_recording(false, true);
        }

        #[test]
        fn a_boot_that_ends_while_stop_waits_binds_nothing_and_succeeds() {
            let content = content_root("stop-released");
            let (game, release, reached) = held(builder());
            let (hooks, bound) = watch_bind(unbounded().1);
            let host = host(&content, game, listening(hooks));
            reached.recv_timeout(HANG).expect("the boot is loading");
            host.request_stop(StopReason::Person);
            let answer = stopping(host);
            drop(release);
            let (stopped, took) = answer.recv_timeout(HANG).expect("stop returns");
            eprintln!("stop-released: {stopped:?} after {took:?}");
            assert_eq!(stopped.expect("in time"), ExitCode::SUCCESS);
            assert!(!bound.load(Ordering::SeqCst), "the listener was bound");
        }

        /// Stop gives up on a loading host; when the load then ends, nothing runs.
        fn an_abandoned_load_costs_nothing(listen: bool) {
            let name = format!("stop-abandoned-{listen}");
            let content = suspended_run(&name);
            let before = saved(&content);
            let (game, ticks, first_tick) = resuming();
            let (game, release, reached) = held(game);
            let (hooks, bound) = watch_bind(first_tick);
            let options = if listen {
                listening(hooks)
            } else {
                StartOptions::default()
            };
            let host = host(&content, game, options);
            reached.recv_timeout(HANG).expect("the boot is loading");
            let ended = host.ended();
            let answer = stopping(host).recv_timeout(WATCHDOG);
            drop(release);
            wait_for_the_end(&ended);
            eprintln!(
                "{name}: {answer:?}, {} ticks, file {}",
                ticks.load(Ordering::SeqCst),
                if saved(&content) == before {
                    "unchanged"
                } else {
                    "CHANGED"
                },
            );
            assert_eq!(saved(&content), before, "the suspended run");
            assert_eq!(ticks.load(Ordering::SeqCst), 0);
            assert!(!bound.load(Ordering::SeqCst), "the listener was bound");
            let (stopped, _) = answer.expect("stop hung for as long as the load did");
            assert_gave_up_booting(stopped);
        }

        #[test]
        fn a_load_a_listener_host_was_stopped_in_costs_no_run() {
            an_abandoned_load_costs_nothing(true);
        }

        #[test]
        fn a_load_a_host_without_a_listener_was_stopped_in_costs_no_run() {
            an_abandoned_load_costs_nothing(false);
        }

        /// Dropping the host is a stop too, without the wait.
        fn a_load_dropped_costs_nothing(listen: bool) {
            let name = format!("stop-dropped-{listen}");
            let content = suspended_run(&name);
            let before = saved(&content);
            let (game, ticks, first_tick) = resuming();
            let (game, release, reached) = held(game);
            let (hooks, bound) = watch_bind(first_tick);
            let options = if listen {
                listening(hooks)
            } else {
                StartOptions::default()
            };
            let host = host(&content, game, options);
            reached.recv_timeout(HANG).expect("the boot is loading");
            let ended = host.ended();
            drop(host);
            drop(release);
            wait_for_the_end(&ended);
            eprintln!(
                "{name}: {} ticks, file {}",
                ticks.load(Ordering::SeqCst),
                if saved(&content) == before {
                    "unchanged"
                } else {
                    "CHANGED"
                },
            );
            assert_eq!(saved(&content), before, "the suspended run");
            assert_eq!(ticks.load(Ordering::SeqCst), 0);
            assert!(!bound.load(Ordering::SeqCst), "the listener was bound");
        }

        #[test]
        fn a_load_a_listener_host_was_dropped_in_costs_no_run() {
            a_load_dropped_costs_nothing(true);
        }

        #[test]
        fn a_load_a_host_without_a_listener_was_dropped_in_costs_no_run() {
            a_load_dropped_costs_nothing(false);
        }

        /// The stop arrives after the boot last looked for one and before the sim starts.
        fn a_stop_just_before_the_sim_starts_costs_nothing(listen: bool, dropped: bool) {
            let name = format!("stop-late-{listen}-{dropped}");
            let content = suspended_run(&name);
            let before = saved(&content);
            let (game, ticks, first_tick) = resuming();
            let (mut hooks, _) = watch_bind(first_tick);
            let (there, reached) = bounded::<()>(1);
            let (go, gate) = bounded::<()>(0);
            hooks.before_sim = Some(Box::new(move || {
                let _ = there.send(());
                let _ = gate.recv();
            }));
            let options = if listen {
                listening(hooks)
            } else {
                StartOptions {
                    hooks,
                    ..StartOptions::default()
                }
            };
            let host = host(&content, game, options);
            reached.recv_timeout(HANG).expect("the boot is loaded");
            let ended = host.ended();
            let host = if dropped {
                drop(host);
                None
            } else {
                host.request_stop(StopReason::Person);
                Some(host)
            };
            drop(go);
            wait_for_the_end(&ended);
            eprintln!(
                "{name}: {} ticks, file {}",
                ticks.load(Ordering::SeqCst),
                if saved(&content) == before {
                    "unchanged"
                } else {
                    "CHANGED"
                },
            );
            assert_eq!(saved(&content), before, "the suspended run");
            assert_eq!(ticks.load(Ordering::SeqCst), 0);
            if let Some(host) = host {
                let (stopped, took) = stopping(host).recv_timeout(HANG).expect("stop returns");
                eprintln!("{name}: {stopped:?} after {took:?}");
                assert_eq!(stopped.expect("in time"), ExitCode::SUCCESS);
            }
        }

        #[test]
        fn a_stop_before_a_listener_binds_runs_no_tick() {
            a_stop_just_before_the_sim_starts_costs_nothing(true, false);
        }

        #[test]
        fn a_stop_before_a_sim_loop_starts_runs_no_tick() {
            a_stop_just_before_the_sim_starts_costs_nothing(false, false);
        }

        #[test]
        fn a_drop_before_a_listener_binds_runs_no_tick() {
            a_stop_just_before_the_sim_starts_costs_nothing(true, true);
        }

        #[test]
        fn a_drop_before_a_sim_loop_starts_runs_no_tick() {
            a_stop_just_before_the_sim_starts_costs_nothing(false, true);
        }
    }

    /// Who gets the last tick: each way out of a hosted game, over a real host.
    #[cfg(feature = "wire")]
    mod closing {
        use super::*;
        use crate::embed::test_game::start_faulted_with;
        use crossbeam_channel::{bounded, never};
        use ludion_engine::{RunSave, Shutdown};
        use ludion_testkit::ScratchDir;
        use std::sync::atomic::AtomicUsize;

        fn folder(name: &str) -> ScratchDir {
            let dir = ScratchDir::new(&format!("embed-closing-{name}"));
            let source = content_root(&format!("closing-{name}"));
            std::fs::create_dir_all(dir.join("scenes")).unwrap();
            std::fs::copy(
                source.join("scenes/main.yaml"),
                dir.join("scenes/main.yaml"),
            )
            .unwrap();
            let _ = std::fs::remove_dir_all(source);
            dir
        }

        fn is_closing(world: &ludion_ecs::World) -> bool {
            world.resource::<Shutdown>().is_some_and(Shutdown::closing)
        }

        /// A game that suspends when it is closing.
        fn saving() -> EngineBuilder {
            builder().run_save().system("save", |world, _| {
                if is_closing(world)
                    && let Some(run) = world.resource_mut::<RunSave>()
                {
                    run.suspend();
                }
            })
        }

        fn shape(listen: bool, paused: bool) -> StartOptions {
            StartOptions {
                listen: listen.then(|| "127.0.0.1:0".to_string()),
                paused,
                ..StartOptions::default()
            }
        }

        /// A host that has run one tick of `game`.
        fn ticked(content: &Path, game: EngineBuilder, listen: bool) -> Embedded {
            let host = host(content, game, shape(listen, true));
            step_hash(&host, 1);
            host
        }

        fn run_file(content: &Path) -> PathBuf {
            content.join("save-root/save/suspend.json")
        }

        fn ready() -> Receiver<()> {
            let (tx, rx) = bounded(1);
            tx.send(()).unwrap();
            rx
        }

        #[test]
        fn ctrl_c_saves() {
            for listen in [true, false] {
                let content = folder(&format!("ctrl-c-{listen}"));
                let host = ticked(&content, saving(), listen);
                let code = crate::host::host_until(host, ready(), never());
                assert_eq!(code, ExitCode::SUCCESS, "listen {listen}");
                assert!(run_file(&content).exists(), "listen {listen}");
            }
        }

        #[test]
        fn a_person_named_before_the_stop_saves() {
            for listen in [true, false] {
                let content = folder(&format!("person-{listen}"));
                let host = ticked(&content, saving(), listen);
                host.request_stop(StopReason::Person);
                assert_eq!(host.stop(), ExitCode::SUCCESS, "listen {listen}");
                assert!(run_file(&content).exists(), "listen {listen}");
            }
        }

        #[test]
        fn a_render_fault_saves_and_fails_the_host() {
            for listen in [true, false] {
                let content = folder(&format!("fault-{listen}"));
                // The scene file sets the project root; the save root is named to stay put.
                let game = saving()
                    .save_root(content.join("save-root"))
                    .persist_profile();
                let host = start_faulted_with(&content, game, shape(listen, false));
                let code = crate::host::host_until(host, never(), never());
                assert_eq!(code, ExitCode::FAILURE, "listen {listen}");
                assert!(run_file(&content).exists(), "listen {listen}");
            }
        }

        #[test]
        fn no_other_way_out_saves() {
            for listen in [true, false] {
                for way in ["supervisor", "wire", "quit", "stop", "drop"] {
                    let case = format!("{way}-{listen}");
                    let content = folder(&case);
                    let game = if way == "quit" {
                        saving().system("quit", |world, ctx| {
                            if ctx.frame.as_u64() == 1
                                && let Some(quit) = world.resource_mut::<Shutdown>()
                            {
                                quit.request();
                            }
                        })
                    } else {
                        saving()
                    };
                    let host = ticked(&content, game, listen);
                    let ended = host.ended();
                    match way {
                        "supervisor" => {
                            let code = crate::host::host_until(host, never(), ready());
                            assert_eq!(code, ExitCode::SUCCESS, "{case}");
                        }
                        "wire" => {
                            let (command, _reply) = StampedCommand::new(Command::EngineShutdown);
                            host.intake.send(command).unwrap();
                            let code = crate::host::host_until(host, never(), never());
                            assert_eq!(code, ExitCode::SUCCESS, "{case}");
                        }
                        "quit" => {
                            host.request(Command::SimStep(SimStepParams {
                                ticks: 1,
                                hash: false,
                            }))
                            .expect("the tick that quits");
                            let code = crate::host::host_until(host, never(), never());
                            assert_eq!(code, ExitCode::SUCCESS, "{case}");
                        }
                        "stop" => assert_eq!(host.stop(), ExitCode::SUCCESS, "{case}"),
                        _ => drop(host),
                    }
                    wait_for_the_end(&ended);
                    assert!(!run_file(&content).exists(), "{case}");
                }
            }
        }

        /// `saving()` with a system that counts the closing ticks and then runs `then` in each.
        fn closing_with(
            then: impl Fn() + Send + Sync + 'static,
        ) -> (EngineBuilder, Arc<AtomicUsize>) {
            let closings = Arc::new(AtomicUsize::new(0));
            let seen = closings.clone();
            let game = saving().system("closing", move |world, _| {
                if is_closing(world) {
                    seen.fetch_add(1, Ordering::SeqCst);
                    then();
                }
            });
            (game, closings)
        }

        #[test]
        fn a_person_then_a_stop_is_one_last_tick() {
            for listen in [true, false] {
                let content = folder(&format!("once-{listen}"));
                let (game, closings) = closing_with(|| {});
                let host = ticked(&content, game, listen);
                host.request_stop(StopReason::Person);
                assert_eq!(host.stop(), ExitCode::SUCCESS, "listen {listen}");
                assert_eq!(closings.load(Ordering::SeqCst), 1, "listen {listen}");
                assert_eq!(saved(&content).len(), 1, "listen {listen}");
            }
        }

        #[test]
        #[allow(clippy::disallowed_methods)]
        fn waiting_for_the_save_does_not_wait_for_a_load() {
            for listen in [true, false] {
                let content = folder(&format!("wait-load-{listen}"));
                let (game, release, reached) = held(saving());
                let host = host(&content, game, shape(listen, false));
                reached.recv_timeout(HANG).expect("the boot is loading");
                host.request_stop(StopReason::Person);
                let asked = Instant::now();
                host.wait_written(HANG);
                let took = asked.elapsed();
                let ended = host.ended();
                drop(release);
                wait_for_the_end(&ended);
                assert!(took < HANG / 2, "listen {listen}: waited {took:?}");
            }
        }

        #[test]
        fn waiting_for_the_save_ends_before_the_engine_has_dropped() {
            struct SlowDrop(Receiver<()>);
            impl Drop for SlowDrop {
                fn drop(&mut self) {
                    let _ = self.0.recv_timeout(HANG);
                }
            }
            for listen in [true, false] {
                let content = folder(&format!("wait-drop-{listen}"));
                let (release, gate) = bounded::<()>(0);
                let held = SlowDrop(gate);
                let (game, _) = closing_with(|| std::thread::sleep(Duration::from_millis(300)));
                let game = game.system("hold", move |_, _| {
                    let _ = &held;
                });
                let host = ticked(&content, game, listen);
                host.request_stop(StopReason::Person);
                host.wait_written(HANG);
                let written = run_file(&content).exists();
                let ended = host.ended();
                let running = ended.try_recv() == Err(crossbeam_channel::TryRecvError::Empty);
                drop(release);
                assert!(written, "listen {listen}: returned before the save");
                assert!(running, "listen {listen}: waited for the drop");
                assert_eq!(host.stop(), ExitCode::SUCCESS, "listen {listen}");
            }
        }

        /// A game whose last tick stays until the sender is dropped.
        fn stuck_at_the_end() -> (EngineBuilder, Sender<()>) {
            let (release, gate) = bounded::<()>(0);
            let (game, _) = closing_with(move || {
                let _ = gate.recv_timeout(HANG);
            });
            (game, release)
        }

        #[test]
        #[allow(clippy::disallowed_methods)]
        fn waiting_for_a_save_that_never_comes_ends_at_the_limit() {
            for listen in [true, false] {
                let content = folder(&format!("wait-stuck-{listen}"));
                let (game, release) = stuck_at_the_end();
                let host = ticked(&content, game, listen);
                host.request_stop(StopReason::Person);
                let limit = Duration::from_millis(500);
                let asked = Instant::now();
                host.wait_written(limit);
                let took = asked.elapsed();
                drop(release);
                assert!(took >= limit, "listen {listen}: {took:?}");
                assert_eq!(host.stop(), ExitCode::SUCCESS, "listen {listen}");
            }
        }

        #[cfg(unix)]
        const SIGNALLED_CHILD: &str = "LUDION_SIGNALLED_HOST_CHILD";
        #[cfg(unix)]
        const SIGNALLED_ROOT: &str = "LUDION_SIGNALLED_HOST_ROOT";

        /// A headless host behind the process's real signal handler. It makes `ticked` once the
        /// handler has had half a second to be installed.
        #[cfg(unix)]
        #[test]
        #[ignore = "the child process of the signal tests"]
        fn signalled_host_child() {
            let (Ok(how), Ok(root)) = (
                std::env::var(SIGNALLED_CHILD),
                std::env::var(SIGNALLED_ROOT),
            ) else {
                return;
            };
            let content = PathBuf::from(root);
            let (game, _release) = if how == "stuck" {
                let (game, release) = stuck_at_the_end();
                (game, Some(release))
            } else {
                (saving(), None)
            };
            let marker = content.join("ticked");
            let game = game.system("ticked", move |_, ctx| {
                if ctx.frame.as_u64() == 30 {
                    std::fs::write(&marker, "").unwrap();
                }
            });
            let host = host(&content, game, StartOptions::default());
            let code = crate::host::host_until_stopped(host, never());
            std::process::exit(i32::from(code != ExitCode::SUCCESS));
        }

        /// Sends a `how` child `terms` SIGTERMs, 700 ms apart: its folder and exit code.
        #[cfg(unix)]
        fn signalled(how: &str, terms: usize) -> (ScratchDir, Option<i32>) {
            use std::process::{Command, Stdio};

            let content = folder(&format!("sigterm-{how}"));
            let mut child = Command::new(std::env::current_exe().unwrap())
                .args([
                    "embed::tests::closing::signalled_host_child",
                    "--exact",
                    "--ignored",
                    "--nocapture",
                    "--test-threads=1",
                ])
                .env(SIGNALLED_CHILD, how)
                .env(SIGNALLED_ROOT, &*content)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .spawn()
                .unwrap();
            let marker = content.join("ticked");
            for _ in 0..2400 {
                if marker.exists() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(25));
            }
            let pid = child.id().to_string();
            for sent in 0..terms {
                if sent > 0 {
                    std::thread::sleep(Duration::from_millis(700));
                }
                let kill = Command::new("kill").args(["-TERM", pid.as_str()]).status();
                assert!(kill.expect("`kill` runs").success());
            }
            for _ in 0..2400 {
                if let Some(status) = child.try_wait().unwrap() {
                    return (content, status.code());
                }
                std::thread::sleep(Duration::from_millis(25));
            }
            let _ = child.kill();
            let _ = child.wait();
            panic!("{how}: the signalled host did not exit");
        }

        #[cfg(unix)]
        #[test]
        fn a_sigterm_saves() {
            let (content, code) = signalled("save", 1);
            assert_eq!(code, Some(0));
            assert!(run_file(&content).exists());
        }

        #[cfg(unix)]
        #[test]
        fn a_later_second_sigterm_leaves_a_host_that_cannot_stop() {
            let (_content, code) = signalled("stuck", 2);
            assert_eq!(code, Some(130));
        }

        #[test]
        fn a_last_tick_that_never_ends_fails_the_stop_and_keeps_the_old_run() {
            let content = folder("stuck-tick");
            let saver = builder().run_save().system("suspend", |world, _| {
                if let Some(run) = world.resource_mut::<RunSave>()
                    && run.pending().is_none()
                {
                    run.suspend();
                }
            });
            assert_eq!(ticked(&content, saver, false).stop(), ExitCode::SUCCESS);
            let before = saved(&content);
            let (game, release) = stuck_at_the_end();
            let host = ticked(&content, game, false);
            let ended = host.ended();
            host.request_stop(StopReason::Person);
            let answer = stopping(host).recv_timeout(HANG);
            let after = saved(&content);
            drop(release);
            wait_for_the_end(&ended);
            let (stopped, took) = answer.expect("stop returns");
            let stuck = stopped.expect_err("the stop gave up");
            assert_eq!(stuck.code, code::SIM_THREAD_STUCK);
            assert!(
                stuck.message.contains("still running a sim tick"),
                "{}",
                stuck.message
            );
            assert!(took >= SIM_STOP_GRACE, "gave up early: {took:?}");
            assert_eq!(after, before);
        }
    }
}
