//! The presenter: a thread that owns a window's renderer and swapchain and paces itself to the
//! display (`Plan/display-paced-present.md`).
//!
//! The sim thread extracts a [`RenderScene`] once per tick and [`publish`](Presenter::publish)es it as
//! a [`PresentPacket`] into a one-slot mailbox — latest wins, the sim never waits beyond a pointer
//! swap. The presenter thread renders a packet it has not seen (or, when the packet carries blend data,
//! every refresh at the alpha between the last two ticks), then presents the last output; under
//! `Fifo` the present blocks in swapchain acquire, so the loop runs at the display's refresh rate and
//! a 120 Hz panel re-presents each tick's image without re-rendering it. Faults and the renderer's
//! probe resolve come back as [`PresenterNote`]s the sim thread drains.
//!
//! The thread talks to its renderer and surface through [`PresentBackend`]; [`WindowBackend`] is the
//! real one, tests substitute a fake. Nothing here touches `World`, `Engine` or a command, and nothing
//! it reads from the clock reaches the sim: this file is the renderer crate's one wall-clock site.

use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use ludion_core::codes::code;
use ludion_core::console;
use ludion_core::diagnostics::{Diagnostic, DiagnosticCode};
use ludion_core::time::FrameIndex;
use ludion_render_graph::{FrameSinks, Gpu, PresentOutcome, PresentTarget, StreamReadback};

use crate::blend::{BlendData, blend, latch_camera};
use crate::camera_latch::CameraLatch;
use crate::graph::{AntiAliasing, FrameSize};
use crate::look_motion::{LookCounts, LookMotion};
use crate::probe_capture::ProbeResolve;
use crate::quality::{Quality, QualityParams};
use crate::render::{RefusedMesh, Renderer};
use crate::scene::RenderScene;

/// The longest the loop parks on the mailbox when there is nothing to present (a minimized window,
/// or no packet yet) — short enough to notice a restore, long enough never to spin.
const IDLE_WAIT: Duration = Duration::from_millis(100);

/// How long the loop parks after a present that was skipped without blocking.
const SKIP_WAIT: Duration = Duration::from_millis(4);

/// Presents between two `LUDION_PRESENT_TRACE` summaries.
const TRACE_INTERVAL: usize = 600;

/// The env var that arms the present trace. Any non-empty value other than `"0"` arms it.
const TRACE_ENV: &str = "LUDION_PRESENT_TRACE";

/// The render-side state the engine pushes into its renderer each frame; the presenter applies it
/// when it differs from the last applied.
#[derive(Clone, Debug, PartialEq)]
pub struct PresentSettings {
    /// The quality preset.
    pub quality: Quality,
    /// The preset's tunable parameters.
    pub params: QualityParams,
    /// The anti-aliasing mode.
    pub anti_aliasing: AntiAliasing,
    /// The player's brightness in EV.
    pub brightness: f32,
    /// Whether the baked GI baseline is held.
    pub gi_hold: bool,
    /// The reflection-probe store directory, if any.
    pub probe_store: Option<PathBuf>,
    /// Whether the renderer culls on the GPU.
    pub frustum_culling: bool,
}

/// When a tick ran on the sim thread's wall clock, for the presenter's trace.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TickStamp {
    /// The instant the tick ran.
    pub at: Instant,
    /// The wall-clock length one tick should occupy.
    pub period: Duration,
    /// Whether the live loop re-based its deadline for this tick (a lag, a speed change, a resume).
    pub rebased: bool,
    /// The oldest host-side input arrival this tick consumed, for the present trace only.
    pub input: Option<Instant>,
    /// The host's cumulative raw mouse total the sim had been given when this tick ran: the late
    /// latch's cut. `None` before any host-tagged motion.
    pub motion: Option<[f64; 2]>,
}

/// One tick's worth of render input, handed from the sim thread to the presenter.
#[derive(Clone)]
pub struct PresentPacket {
    /// The tick's frame index.
    pub frame: FrameIndex,
    /// The extracted scene; immutable, shared with any stream render of the same pass.
    pub scene: Arc<RenderScene>,
    /// The render and output extents.
    pub size: FrameSize,
    /// Render-side settings in force for this frame.
    pub settings: PresentSettings,
    /// The tick's wall-clock stamp, when the live loop supplies one.
    pub tick: Option<TickStamp>,
    /// The poses and keys that let a display-rate frame blend toward this tick, when the host
    /// collected them.
    pub blend: Option<Arc<BlendData>>,
    /// Re-resolves the tick's camera with fresher look, when the host built one; the presenter does
    /// not read it.
    pub camera_latch: Option<Arc<dyn CameraLatch>>,
    /// Counts the worlds the host has loaded: a failure reported in one is news again in the next.
    pub world: u64,
    /// How many edits the host had applied when the scene was extracted.
    pub edits: u64,
    /// The host's frame timeline: a load or restore starts a new one, and its frame indices may
    /// repeat those of the last.
    pub timeline: u64,
}

impl PresentPacket {
    /// Which image this packet draws: a paused host's edit changes it without a tick, and a restore
    /// can return to a frame index with other contents.
    fn image(&self) -> Image {
        (self.world, self.timeline, self.frame, self.edits)
    }

    /// Whether the frame indices of the two packets count in one run.
    fn same_run(&self, other: &PresentPacket) -> bool {
        (self.world, self.timeline) == (other.world, other.timeline)
    }
}

/// A [`PresentPacket`]'s world, timeline, frame and edit count.
type Image = (u64, u64, FrameIndex, u64);

/// What the presenter sends back to the sim thread.
#[derive(Debug)]
pub enum PresenterNote {
    /// A permanent fault ([`ends_rendering`]); the presenter has stopped presenting.
    Fault(Diagnostic),
    /// The renderer's probe resolve changed.
    Probes(ProbeResolve),
    /// The meshes the renderer draws nothing for, sent with each new tick that has any.
    RefusedMeshes(Vec<RefusedMesh>),
    /// A non-fatal failure to log, deduplicated.
    Log(Diagnostic),
}

/// The renderer and surface behind a [`Presenter`]; the thread owns it for its lifetime.
pub trait PresentBackend: Send {
    /// Renders `packet` into the backend's own output, applying its settings first.
    ///
    /// # Errors
    /// Whatever the render raises (what [`ends_rendering`] names is fatal to the presenter;
    /// anything else is logged).
    fn render(&mut self, packet: &PresentPacket) -> Result<(), Diagnostic>;
    /// Presents the last rendered output; blocks at the display's rate. A no-op before the first
    /// render. Returns [`PresentOutcome::Skipped`] when nothing was presented and the call did not
    /// block, so the loop paces itself instead of spinning.
    ///
    /// # Errors
    /// `L2007` if the surface is permanently unavailable.
    fn present(&mut self) -> Result<PresentOutcome, Diagnostic>;
    /// The renderer's probe resolve so far, if it has one.
    fn probe_resolve(&self) -> Option<ProbeResolve>;
    /// Hot-reloads one shader on the backend's renderer; returns the new shader generation.
    ///
    /// # Errors
    /// `SHADER_RELOAD_INVALID` for an unknown path, or the compile error.
    fn reload_shader(&mut self, path: &str, source: String) -> Result<u64, Diagnostic>;
    /// Whether there is nothing to present into (a 0×0 surface).
    fn idle(&self) -> bool;
    /// The surface's maximum frame latency, when the backend has a swapchain.
    fn frame_latency(&self) -> Option<u32> {
        None
    }

    /// Whether the GPU under this backend stalled: its surface is then never released, because
    /// releasing one waits for the GPU without a limit.
    fn stalled(&self) -> bool {
        false
    }

    /// The meshes the backend's renderer draws nothing for.
    fn refused_meshes(&self) -> Vec<RefusedMesh> {
        Vec::new()
    }
}

struct Slot {
    packet: Option<PresentPacket>,
    /// The first tick whose cuts `packet` carries: its own frame, or an earlier one merged in.
    covers_from: FrameIndex,
    reloads: Vec<(String, String)>,
    closed: bool,
}

struct Shared {
    slot: Mutex<Slot>,
    wake: Condvar,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, Slot> {
        self.slot.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// The handle to a running presenter thread. Dropping it closes the mailbox and joins the thread.
pub struct Presenter {
    shared: Arc<Shared>,
    notes: Receiver<PresenterNote>,
    thread: Option<JoinHandle<()>>,
}

impl Presenter {
    /// Starts the thread over `backend`. Reads `LUDION_PRESENT_TRACE` once. `look` is the host's
    /// raw mouse total when the late latch is on; `None` leaves every frame as the tick drew it.
    pub fn spawn(backend: Box<dyn PresentBackend>, look: Option<Arc<LookMotion>>) -> Presenter {
        let shared = Arc::new(Shared {
            slot: Mutex::new(Slot {
                packet: None,
                covers_from: FrameIndex(0),
                reloads: Vec::new(),
                closed: false,
            }),
            wake: Condvar::new(),
        });
        let (notes_tx, notes) = mpsc::channel();
        let trace = PresentTrace::from_env();
        let thread = {
            let shared = Arc::clone(&shared);
            std::thread::Builder::new()
                .name("ludion-presenter".to_owned())
                .spawn(move || {
                    let mut backend = backend;
                    run_loop(&shared, backend.as_mut(), &notes_tx, trace, look.as_deref());
                    // Leaked: the process is on its way out, and the release would hang it.
                    if backend.stalled() {
                        std::mem::forget(backend);
                    }
                })
                .expect("spawning the presenter thread")
        };
        Presenter {
            shared,
            notes,
            thread: Some(thread),
        }
    }

    /// Replaces the mailbox's packet with `packet` and wakes the presenter. Never waits on it. A packet
    /// it replaces unseen hands its blend cuts to `packet`, so the presenter still blends across the
    /// ticks it never saw.
    pub fn publish(&self, mut packet: PresentPacket) {
        let mut slot = self.shared.lock();
        slot.covers_from = match slot.packet.take() {
            Some(replaced) => merge_replaced(replaced, &mut packet, slot.covers_from),
            None => packet.frame,
        };
        slot.packet = Some(packet);
        drop(slot);
        self.shared.wake.notify_one();
    }

    /// Queues a shader hot reload for the presenter's renderer; a failure comes back as a
    /// [`PresenterNote::Log`].
    pub fn reload_shader(&self, path: &str, source: String) {
        self.shared.lock().reloads.push((path.to_owned(), source));
        self.shared.wake.notify_one();
    }

    /// Drains the notes the presenter has sent since the last call, oldest first.
    pub fn take_notes(&self) -> Vec<PresenterNote> {
        self.notes.try_iter().collect()
    }
}

impl Drop for Presenter {
    fn drop(&mut self) {
        self.shared.lock().closed = true;
        self.shared.wake.notify_one();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// Whether a failure with the code `fault` ends the rendering for good: a dead window surface
/// (`L2007`), a lost device (`L2011`) or a stalled GPU (`L2013`).
///
/// # Example
/// ```
/// use ludion_core::codes::code;
/// assert!(ludion_renderer::ends_rendering(code::RENDER_GPU_STALLED));
/// assert!(!ludion_renderer::ends_rendering(code::RENDER_READBACK_FAILED));
/// ```
pub fn ends_rendering(fault: DiagnosticCode) -> bool {
    [
        code::WINDOW_PRESENTATION_UNAVAILABLE,
        code::RENDER_DEVICE_LOST,
        code::RENDER_GPU_STALLED,
    ]
    .contains(&fault)
}

/// The presenter loop — the renderer crate's one wall-clock site, reading `Instant::now` only to
/// time its own acquire+present and feed the opt-in trace; nothing it reads reaches the sim.
#[allow(clippy::disallowed_methods)]
fn run_loop(
    shared: &Shared,
    backend: &mut dyn PresentBackend,
    notes: &Sender<PresenterNote>,
    mut trace: Option<PresentTrace>,
    look: Option<&LookMotion>,
) {
    if let Some(trace) = trace.as_mut() {
        trace.frame_latency = backend.frame_latency();
    }
    let mut current: Option<PresentPacket> = None;
    let mut prev_blend: Option<(Arc<RenderScene>, Arc<BlendData>)> = None;
    // The last drawn image, and whether it was drawn at alpha 1 (a settled image needs no redraw).
    let mut drawn: Option<(Image, bool)> = None;
    // The extra look the last drawn image carried; a settled frame redraws when it changes.
    let mut drawn_extra: Option<[f32; 2]> = None;
    let mut dead = false;
    let mut last_probes = ProbeResolve::default();
    let mut last_error: Option<String> = None;
    let mut world = 0;
    let mut skipped = false;
    loop {
        let (packet, covers_from, reloads) = {
            let mut slot = shared.lock();
            if slot.closed {
                return;
            }
            (
                slot.packet.take(),
                slot.covers_from,
                std::mem::take(&mut slot.reloads),
            )
        };
        for (path, source) in reloads {
            if let Err(diag) = backend.reload_shader(&path, source) {
                let _ = notes.send(PresenterNote::Log(diag));
            }
        }
        if dead {
            wait(shared, IDLE_WAIT);
            continue;
        }
        if let Some(packet) = &packet
            && packet.world != world
        {
            world = packet.world;
            last_error = None;
        }
        let mut new_tick = false;
        if let Some(packet) = packet
            && current.as_ref().is_none_or(|c| c.image() != packet.image())
        {
            // A repaint of an edit is not a second tick.
            let ticked = current
                .as_ref()
                .is_none_or(|c| !c.same_run(&packet) || c.frame != packet.frame);
            if let (Some(trace), Some(tick), true) = (trace.as_mut(), packet.tick, ticked) {
                trace.note_tick(packet.frame, tick);
            }
            prev_blend = blend_source(current.as_ref(), &packet, covers_from);
            current = Some(packet);
            new_tick = true;
        }
        let mut blended_now = false;
        let mut latched_now = false;
        let mut latch_oldest = None;
        let mut failure = None;
        // After a skipped present, only a new tick is worth a render: a blend redrawn for a frame
        // nobody is acquiring would just burn the GPU.
        if let Some(cur) = current.as_ref()
            && (new_tick || !skipped)
        {
            let blending = match (&prev_blend, &cur.blend) {
                (Some((prev_scene, prev)), Some(next)) => {
                    let alpha = alpha_at(Instant::now(), cur.tick);
                    (alpha < 1.0).then_some((prev_scene, prev, next, alpha))
                }
                _ => None,
            };
            let settled = blending.is_none();
            let extra = latch_extra(look.map(LookMotion::load), cur);
            if !(settled && drawn == Some((cur.image(), true)) && extra == drawn_extra) {
                let scene = blending.map(|(prev_scene, prev, next, alpha)| {
                    Arc::new(blend(prev_scene, prev, &cur.scene, next, alpha))
                });
                let latched = match (extra, cur.camera_latch.as_deref()) {
                    (Some(extra), Some(latch)) => {
                        latched_scene(latch, extra, scene.as_deref().unwrap_or(&cur.scene))
                    }
                    _ => None,
                };
                latched_now = latched.is_some();
                let scene = latched.map(Arc::new).or(scene);
                let result = match scene {
                    Some(scene) => backend.render(&PresentPacket {
                        scene,
                        ..cur.clone()
                    }),
                    None => backend.render(cur),
                };
                match result {
                    Ok(()) => {
                        drawn = Some((cur.image(), settled));
                        drawn_extra = extra;
                        blended_now = !settled;
                        // Every render consumes the pending arrival, latched or not, so a later
                        // latched sample counts only from motion newer than this image.
                        let oldest = look.and_then(LookMotion::take_oldest);
                        latch_oldest = oldest.filter(|_| latched_now);
                        if let Some(probes) = backend.probe_resolve()
                            && probes != last_probes
                        {
                            last_probes = probes.clone();
                            let _ = notes.send(PresenterNote::Probes(probes));
                        }
                        // Not remembered: a reload of the same bad scene must report again.
                        if new_tick {
                            let refused = backend.refused_meshes();
                            if !refused.is_empty() {
                                let _ = notes.send(PresenterNote::RefusedMeshes(refused));
                            }
                        }
                    }
                    Err(diag) => failure = Some(diag),
                }
            }
        }
        if let Some(diag) = failure {
            // Not retried: the failed packet is dropped and the last good image keeps presenting.
            current = None;
            prev_blend = None;
            if report(notes, &mut last_error, diag) {
                dead = true;
                continue;
            }
        }
        if backend.idle() || drawn.is_none() {
            wait(shared, IDLE_WAIT);
            continue;
        }
        let started = Instant::now();
        skipped = false;
        match backend.present() {
            Err(diag) => {
                if report(notes, &mut last_error, diag) {
                    dead = true;
                }
            }
            Ok(PresentOutcome::Presented) => {
                if let (Some(trace), Some(((_, _, frame, _), _))) = (trace.as_mut(), drawn) {
                    let now = Instant::now();
                    if latched_now {
                        trace.note_latched(latch_oldest, now);
                    }
                    trace.note_present(frame, started.elapsed(), blended_now, now);
                }
            }
            // Nothing paced this iteration (occluded, stale or timed-out swapchain): park instead of
            // re-rendering a blend in a tight loop.
            Ok(PresentOutcome::Skipped) => {
                skipped = true;
                if let Some(trace) = trace.as_mut() {
                    trace.skips += 1;
                }
                wait(shared, SKIP_WAIT);
            }
        }
    }
}

/// Folds the blend cuts of `replaced` — a packet the presenter never took — into `packet`, the
/// next one published, and returns the first tick whose cuts `packet` now carries (`covers_from` is
/// `replaced`'s own). A gap in frame numbers means a tick was never published, and another world or
/// timeline does not continue this one: either restarts the chain.
/// A replaced packet without blend data, or a re-based one, forces a snap.
fn merge_replaced(
    replaced: PresentPacket,
    packet: &mut PresentPacket,
    covers_from: FrameIndex,
) -> FrameIndex {
    // The latch cut needs no merge: the newer packet's `motion` already covers the replaced one's.
    // First, before any early return: the oldest input of a skipped tick must reach the trace.
    if let Some(older) = replaced.tick.and_then(|tick| tick.input)
        && let Some(tick) = packet.tick.as_mut()
    {
        tick.input = Some(tick.input.map_or(older, |own| own.min(older)));
    }
    if !replaced.same_run(packet) || replaced.frame.0 + 1 != packet.frame.0 {
        return packet.frame;
    }
    let rebased = replaced.tick.is_some_and(|tick| tick.rebased);
    match (&replaced.blend, packet.blend.as_mut()) {
        (Some(old), Some(new)) => {
            if !old.snaps.is_empty() {
                let new = Arc::make_mut(new);
                new.snaps.extend_from_slice(&old.snaps);
                new.snaps.sort_unstable();
                new.snaps.dedup();
            }
        }
        (None, Some(_)) => return packet.frame,
        _ => {}
    }
    if rebased && let Some(tick) = packet.tick.as_mut() {
        tick.rebased = true;
    }
    covers_from
}

/// The extra look (degrees) the latch applies over `packet`'s tick: `Some` only with a locked pointer,
/// a latch and a tick on the packet, and raw counts the tick has not consumed.
fn latch_extra(look: Option<LookCounts>, packet: &PresentPacket) -> Option<[f32; 2]> {
    let counts = look.filter(|counts| counts.locked)?;
    let latch = packet.camera_latch.as_deref()?;
    let cut = packet.tick?.motion.unwrap_or([0.0; 2]);
    let (dx, dy) = (counts.total[0] - cut[0], counts.total[1] - cut[1]);
    (dx != 0.0 || dy != 0.0).then(|| latch.look_from_counts(dx as f32, dy as f32))
}

/// `scene` with its camera re-resolved by `extra` look; `None` when the latch cannot resolve.
fn latched_scene(
    latch: &dyn CameraLatch,
    extra: [f32; 2],
    scene: &RenderScene,
) -> Option<RenderScene> {
    let tick = latch.resolve([0.0; 2])?;
    let latched = latch.resolve(extra)?;
    let mut out = scene.clone();
    latch_camera(&mut out, &tick, &latched);
    Some(out)
}

/// The previous tick's scene and blend data when `next` can blend toward it: both ticks are of one
/// world and timeline and carry data, every tick between them reached the presenter as a merged cut set
/// (`covers_from`) and `next` was not a re-based tick.
fn blend_source(
    current: Option<&PresentPacket>,
    next: &PresentPacket,
    covers_from: FrameIndex,
) -> Option<(Arc<RenderScene>, Arc<BlendData>)> {
    let current = current?;
    next.blend.as_ref()?;
    let contiguous = current.same_run(next) && current.frame.0 + 1 == covers_from.0;
    let rebased = next.tick.is_some_and(|tick| tick.rebased);
    (contiguous && !rebased)
        .then(|| current.blend.clone().map(|d| (current.scene.clone(), d)))
        .flatten()
}

/// How far `now` is through `tick`'s period, clamped to `0..=1`; `1.0` with no tick, a zero period
/// or a `now` before the tick. Takes `now` so it is not a clock site.
fn alpha_at(now: Instant, tick: Option<TickStamp>) -> f32 {
    let Some(tick) = tick else { return 1.0 };
    if tick.period.is_zero() || now < tick.at {
        return 1.0;
    }
    (now.duration_since(tick.at).as_secs_f32() / tick.period.as_secs_f32()).clamp(0.0, 1.0)
}

/// Sends `diag` as a fault or a deduplicated log note; true when it was fatal.
fn report(
    notes: &Sender<PresenterNote>,
    last_error: &mut Option<String>,
    diag: Diagnostic,
) -> bool {
    if ends_rendering(diag.code) {
        let _ = notes.send(PresenterNote::Fault(diag));
        return true;
    }
    let rendered = diag.to_string();
    if last_error.as_deref() != Some(rendered.as_str()) {
        let _ = notes.send(PresenterNote::Log(diag));
        *last_error = Some(rendered);
    }
    false
}

/// Parks until something is published, a reload is queued, the handle closes, or `timeout` passes.
fn wait(shared: &Shared, timeout: Duration) {
    let slot = shared.lock();
    if slot.closed || slot.packet.is_some() || !slot.reloads.is_empty() {
        return;
    }
    let _ = shared
        .wake
        .wait_timeout(slot, timeout)
        .unwrap_or_else(PoisonError::into_inner);
}

/// The armed `LUDION_PRESENT_TRACE` state: counts over one [`TRACE_INTERVAL`] of presents, printed
/// to stderr. Pure observation, shaped like the live loop's `TickTrace`.
struct PresentTrace {
    presents: usize,
    distinct: usize,
    repeats: usize,
    gaps: u64,
    rebased: usize,
    blended: usize,
    skips: usize,
    last_frame: Option<FrameIndex>,
    waits_ms: Vec<f64>,
    window_start: Option<Instant>,
    /// The oldest input arrival not yet presented, with the frame that carries it.
    pending_input: Option<(FrameIndex, Instant)>,
    input_ms: Vec<f64>,
    /// Presents of a frame re-resolved with fresher look, and their oldest-look→present times.
    latched: usize,
    latch_ms: Vec<f64>,
    frame_latency: Option<u32>,
}

impl PresentTrace {
    fn from_env() -> Option<PresentTrace> {
        let armed = std::env::var(TRACE_ENV).is_ok_and(|value| !value.is_empty() && value != "0");
        armed.then(|| PresentTrace {
            presents: 0,
            distinct: 0,
            repeats: 0,
            gaps: 0,
            rebased: 0,
            blended: 0,
            skips: 0,
            last_frame: None,
            waits_ms: Vec::with_capacity(TRACE_INTERVAL),
            window_start: None,
            pending_input: None,
            input_ms: Vec::with_capacity(TRACE_INTERVAL),
            latched: 0,
            latch_ms: Vec::new(),
            frame_latency: None,
        })
    }

    fn note_tick(&mut self, frame: FrameIndex, tick: TickStamp) {
        if tick.rebased {
            self.rebased += 1;
        }
        if let Some(input) = tick.input {
            let oldest = self
                .pending_input
                .map_or(input, |(_, held)| held.min(input));
            self.pending_input = Some((frame, oldest));
        }
    }

    /// Records a latched present at `now`; `oldest` is the first look count it carried.
    fn note_latched(&mut self, oldest: Option<Instant>, now: Instant) {
        self.latched += 1;
        if let Some(oldest) = oldest {
            self.latch_ms
                .push(now.saturating_duration_since(oldest).as_secs_f64() * 1000.0);
        }
    }

    /// Records one present of `frame` that returned at `now`, `wait` after it started. The first
    /// present of a frame carrying input takes the input→present sample.
    fn note_present(&mut self, frame: FrameIndex, wait: Duration, blended: bool, now: Instant) {
        if let Some((input_frame, input)) = self.pending_input
            && input_frame == frame
        {
            self.input_ms
                .push(now.saturating_duration_since(input).as_secs_f64() * 1000.0);
            self.pending_input = None;
        }
        let start = *self.window_start.get_or_insert(now - wait);
        self.presents += 1;
        self.blended += usize::from(blended);
        match self.last_frame {
            Some(last) if last == frame => self.repeats += 1,
            Some(last) => {
                self.distinct += 1;
                self.gaps += frame.0.saturating_sub(last.0).saturating_sub(1);
            }
            None => self.distinct += 1,
        }
        self.last_frame = Some(frame);
        self.waits_ms.push(wait.as_secs_f64() * 1000.0);
        if self.presents >= TRACE_INTERVAL {
            self.report(now.duration_since(start));
        }
    }

    fn report(&mut self, elapsed: Duration) {
        self.waits_ms.sort_by(f64::total_cmp);
        self.input_ms.sort_by(f64::total_cmp);
        self.latch_ms.sort_by(f64::total_cmp);
        let percentile = |sorted: &[f64], fraction: f64| {
            let index = ((sorted.len() as f64 * fraction).ceil() as usize).max(1) - 1;
            sorted[index.min(sorted.len() - 1)]
        };
        let at = |fraction: f64| percentile(&self.waits_ms, fraction);
        let input = if self.input_ms.is_empty() {
            "n/a".to_string()
        } else {
            format!(
                "p50 {:.1} ms p95 {:.1} ms (n {})",
                percentile(&self.input_ms, 0.50),
                percentile(&self.input_ms, 0.95),
                self.input_ms.len()
            )
        };
        let latch = if self.latch_ms.is_empty() {
            "n/a".to_string()
        } else {
            format!(
                "p50 {:.1} ms p95 {:.1} ms (n {})",
                percentile(&self.latch_ms, 0.50),
                percentile(&self.latch_ms, 0.95),
                self.latch_ms.len()
            )
        };
        let latency = self
            .frame_latency
            .map_or_else(|| "?".to_string(), |latency| latency.to_string());
        console::error_line(format_args!(
            "present-trace: {:.1} presents/s, {} distinct frames, {} repeats, {} frame-index gaps, \
             {} rebased ticks, {} blended presents, {} skipped presents, \
             acquire+present p50 {:.2} ms p99 {:.2} ms, \
             input→present {}, frame latency {}, {} latched presents, latched look→present {}",
            self.presents as f64 / elapsed.as_secs_f64().max(1e-9),
            self.distinct,
            self.repeats,
            self.gaps,
            self.rebased,
            self.blended,
            self.skips,
            at(0.50),
            at(0.99),
            input,
            latency,
            self.latched,
            latch
        ));
        self.presents = 0;
        self.distinct = 0;
        self.repeats = 0;
        self.gaps = 0;
        self.rebased = 0;
        self.blended = 0;
        self.skips = 0;
        self.waits_ms.clear();
        self.input_ms.clear();
        self.latched = 0;
        self.latch_ms.clear();
        self.window_start = None;
    }
}

/// The real backend: a [`Renderer`], the private ring whose textures hold the rendered output, and
/// the window's [`PresentTarget`].
pub struct WindowBackend {
    renderer: Renderer,
    ring: Option<StreamReadback<FrameIndex>>,
    ring_size: Option<FrameSize>,
    target: PresentTarget,
    applied: Option<PresentSettings>,
}

impl WindowBackend {
    /// Builds a backend over `gpu` and the window's `target`. The renderer is built on `gpu`
    /// itself, and the blit to the window goes through the renderer's context; the caller passes a
    /// [`Gpu::share`] when it keeps its own handle.
    ///
    /// # Errors
    /// Whatever [`Renderer::from_gpu`] raises.
    pub fn new(gpu: Gpu, target: PresentTarget) -> Result<WindowBackend, Diagnostic> {
        let renderer = Renderer::from_gpu(gpu)?;
        Ok(WindowBackend {
            renderer,
            ring: None,
            ring_size: None,
            target,
            applied: None,
        })
    }

    fn apply(&mut self, settings: &PresentSettings) {
        if self.applied.as_ref() == Some(settings) {
            return;
        }
        self.renderer.set_quality(settings.quality, settings.params);
        self.renderer.set_anti_aliasing(settings.anti_aliasing);
        self.renderer.set_brightness(settings.brightness);
        self.renderer.set_gi_hold(settings.gi_hold);
        self.renderer.set_probe_store(settings.probe_store.clone());
        self.renderer.set_frustum_culling(settings.frustum_culling);
        self.applied = Some(settings.clone());
    }
}

impl PresentBackend for WindowBackend {
    fn stalled(&self) -> bool {
        self.renderer.gpu().stall().is_some()
    }

    fn render(&mut self, packet: &PresentPacket) -> Result<(), Diagnostic> {
        self.apply(&packet.settings);
        if self.ring.is_none() || self.ring_size != Some(packet.size) {
            self.ring = Some(self.renderer.new_stream_readback(packet.size)?);
            self.ring_size = Some(packet.size);
        }
        let ring = self.ring.as_mut().expect("ring built above");
        self.renderer.render_frame(
            &packet.scene,
            packet.size,
            ring,
            packet.frame,
            None,
            FrameSinks {
                readback: false,
                present: None,
            },
            None,
        )?;
        Ok(())
    }

    fn present(&mut self) -> Result<PresentOutcome, Diagnostic> {
        match self.ring.as_ref().and_then(StreamReadback::last_output) {
            Some(output) => self.target.present(self.renderer.gpu(), output),
            None => Ok(PresentOutcome::Skipped),
        }
    }

    fn probe_resolve(&self) -> Option<ProbeResolve> {
        Some(self.renderer.probe_resolve())
    }

    fn reload_shader(&mut self, path: &str, source: String) -> Result<u64, Diagnostic> {
        self.renderer.reload_shader(path, source)
    }

    fn idle(&self) -> bool {
        let (width, height) = self.target.requested_size();
        width == 0 || height == 0
    }

    fn frame_latency(&self) -> Option<u32> {
        Some(self.target.frame_latency())
    }

    fn refused_meshes(&self) -> Vec<RefusedMesh> {
        self.renderer.refused_meshes()
    }
}

#[cfg(test)]
#[allow(clippy::disallowed_methods)] // tests stamp ticks on the wall clock
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};

    use crate::scene::{MeshInstance, MeshShape};
    use ludion_core::ids::EntityId;
    use ludion_core::math::glam::{Mat3, Mat4, Vec3};

    #[derive(Default)]
    struct Log {
        renders: Vec<u64>,
        /// The x translation of the first mesh at each render, parallel to `renders`.
        xs: Vec<f32>,
        /// Every mesh's x translation at each render.
        mesh_xs: Vec<Vec<f32>>,
        presents: usize,
        /// The camera's x position at each render.
        cam_xs: Vec<f32>,
        /// The scene's origin at each render.
        origins: Vec<Vec3>,
    }

    /// Renders are logged; `present` blocks on `gate` until a token arrives (or the sender drops),
    /// standing in for a display that paces the loop.
    struct Fake {
        log: Arc<Mutex<Log>>,
        gate: Receiver<()>,
    }

    impl PresentBackend for Fake {
        fn render(&mut self, packet: &PresentPacket) -> Result<(), Diagnostic> {
            let mut log = self.log.lock().unwrap();
            log.renders.push(packet.frame.0);
            log.cam_xs.push(packet.scene.camera.position.x);
            log.origins.push(packet.scene.origin);
            if let Some(mesh) = packet.scene.meshes.first() {
                log.xs.push(mesh.model.w_axis.x);
            }
            log.mesh_xs.push(
                packet
                    .scene
                    .meshes
                    .iter()
                    .map(|m| m.model.w_axis.x)
                    .collect(),
            );
            Ok(())
        }
        fn present(&mut self) -> Result<PresentOutcome, Diagnostic> {
            let _ = self.gate.recv();
            self.log.lock().unwrap().presents += 1;
            Ok(PresentOutcome::Presented)
        }
        fn probe_resolve(&self) -> Option<ProbeResolve> {
            None
        }
        fn reload_shader(&mut self, _: &str, _: String) -> Result<u64, Diagnostic> {
            Ok(0)
        }
        fn idle(&self) -> bool {
            false
        }
    }

    fn packet(frame: u64) -> PresentPacket {
        PresentPacket {
            frame: FrameIndex(frame),
            scene: Arc::new(RenderScene::empty((16, 16))),
            size: FrameSize::native(16, 16),
            settings: PresentSettings {
                quality: Quality::FULL,
                params: QualityParams::MEDIUM,
                anti_aliasing: AntiAliasing::Off,
                brightness: 0.0,
                gi_hold: false,
                probe_store: None,
                frustum_culling: true,
            },
            tick: None,
            blend: None,
            camera_latch: None,
            world: 0,
            edits: 0,
            timeline: 0,
        }
    }

    const KEY: EntityId = EntityId::new(1, 0);
    const KEY_B: EntityId = EntityId::new(2, 0);

    fn mesh_at(model: Mat4) -> MeshInstance {
        MeshInstance {
            porosity: crate::DEFAULT_POROSITY,
            coat: [0.0; 2],
            medium: 1.0,
            shape: MeshShape::Cube,
            model,
            normal_matrix: Mat3::from_mat4(model),
            color: [1.0; 4],
            material: [0.5, 0.0, 0.0],
            use_vertex_material: false,
            fade: 1.0,
            fade_height_min: -f32::MAX,
            flash: 0.0,
            flash_color: [1.0; 3],
            wrap: 0.0,
            scatter_color: [1.0; 3],
            bone_offset: 0,
            cast_shadows: true,
            rain_occluder: true,
            viewmodel: false,
            rim: [0.0; 4],
        }
    }

    /// Two keyed meshes: `KEY` at x = `frame`, `KEY_B` at x = 10 × `frame`; `snaps` names the entities
    /// cut this tick. The period is so long that alpha stays ~0 however long a loaded box deschedules the
    /// test thread (a tick stamped in the future would read as alpha 1).
    fn pair(frame: u64, now: Instant, snaps: &[EntityId]) -> PresentPacket {
        let a = Mat4::from_translation(Vec3::new(frame as f32, 0.0, 0.0));
        let b = Mat4::from_translation(Vec3::new(10.0 * frame as f32, 0.0, 0.0));
        let mut scene = RenderScene::empty((16, 16));
        scene.meshes.extend([mesh_at(a), mesh_at(b)]);
        PresentPacket {
            scene: Arc::new(scene),
            tick: Some(TickStamp {
                at: now,
                period: Duration::from_secs(1_000_000_000),
                rebased: false,
                input: None,
                motion: None,
            }),
            blend: Some(Arc::new(BlendData {
                poses: vec![(KEY, a), (KEY_B, b)],
                snaps: snaps.to_vec(),
                meshes: vec![Some(KEY), Some(KEY_B)].into(),
                ..BlendData::default()
            })),
            ..packet(frame)
        }
    }

    /// Frames 1, 2, 3 reach the mailbox while the loop is blocked presenting frame 1, so 2 is
    /// replaced unseen; returns every mesh's x in the render of frame 3.
    fn frame_three_xs(snaps_on_two: &[EntityId]) -> Vec<f32> {
        let (presenter, log, gate_tx) = spawn_fake();
        let now = Instant::now();
        presenter.publish(pair(1, now, &[]));
        until("frame 1 rendered", || {
            log.lock().unwrap().renders.len() == 1
        });
        presenter.publish(pair(2, now, snaps_on_two));
        presenter.publish(pair(3, now, &[]));
        gate_tx.send(()).unwrap();
        until("frame 3 rendered", || {
            log.lock().unwrap().renders.len() >= 2
        });
        let log = log.lock().unwrap();
        assert_eq!(log.renders[1], 3, "frame 2 was replaced unseen");
        log.mesh_xs[1].clone()
    }

    #[test]
    fn a_replaced_packet_keeps_its_cuts_and_the_blend_spans_the_gap() {
        // The entity cut on the lost tick snaps; the other blends from frame 1 (alpha ~ 0).
        let xs = frame_three_xs(&[KEY_B]);
        assert!((xs[0] - 1.0).abs() < 0.01, "{xs:?}");
        assert_eq!(xs[1], 30.0, "{xs:?}");
        // No cuts: neither entity snaps.
        let xs = frame_three_xs(&[]);
        assert!((xs[0] - 1.0).abs() < 0.01, "{xs:?}");
        assert!((xs[1] - 10.0).abs() < 0.1, "{xs:?}");
    }

    #[test]
    fn a_skipped_present_parks_instead_of_spinning() {
        struct Skipping(Arc<Mutex<Log>>);
        impl PresentBackend for Skipping {
            fn render(&mut self, packet: &PresentPacket) -> Result<(), Diagnostic> {
                self.0.lock().unwrap().renders.push(packet.frame.0);
                Ok(())
            }
            fn present(&mut self) -> Result<PresentOutcome, Diagnostic> {
                self.0.lock().unwrap().presents += 1;
                Ok(PresentOutcome::Skipped)
            }
            fn probe_resolve(&self) -> Option<ProbeResolve> {
                None
            }
            fn reload_shader(&mut self, _: &str, _: String) -> Result<u64, Diagnostic> {
                Ok(0)
            }
            fn idle(&self) -> bool {
                false
            }
        }
        let log = Arc::new(Mutex::new(Log::default()));
        let presenter = Presenter::spawn(Box::new(Skipping(Arc::clone(&log))), None);
        let now = Instant::now();
        presenter.publish(pair(1, now, &[]));
        presenter.publish(pair(2, now, &[]));
        std::thread::sleep(Duration::from_millis(300));
        drop(presenter);
        let log = log.lock().unwrap();
        // 4 ms parks bound the attempts near 75; a spin would be orders of magnitude more.
        assert!(log.presents < 150, "{} present attempts", log.presents);
        assert!(
            log.renders.len() <= 2,
            "blends re-rendered: {:?}",
            log.renders
        );
    }

    /// A one-mesh packet whose entity sits at x = `frame`, with matching blend data, stamped `at`
    /// with a `period` tick.
    fn blendable(frame: u64, at: Instant, period: Duration, rebased: bool) -> PresentPacket {
        let model = Mat4::from_translation(Vec3::new(frame as f32, 0.0, 0.0));
        let mut scene = RenderScene::empty((16, 16));
        scene.meshes.push(mesh_at(model));
        PresentPacket {
            scene: Arc::new(scene),
            tick: Some(TickStamp {
                at,
                period,
                rebased,
                input: None,
                motion: None,
            }),
            blend: Some(Arc::new(BlendData {
                poses: vec![(KEY, model)],
                meshes: vec![Some(KEY)].into(),
                ..BlendData::default()
            })),
            ..packet(frame)
        }
    }

    fn spawn_fake() -> (Presenter, Arc<Mutex<Log>>, mpsc::Sender<()>) {
        let log = Arc::new(Mutex::new(Log::default()));
        let (gate_tx, gate) = mpsc::channel();
        let presenter = Presenter::spawn(
            Box::new(Fake {
                log: Arc::clone(&log),
                gate,
            }),
            None,
        );
        (presenter, log, gate_tx)
    }

    #[test]
    fn a_packet_blends_between_ticks_and_never_extrapolates() {
        let (presenter, log, gate_tx) = spawn_fake();
        let far = Duration::from_secs(10);
        let now = Instant::now();
        presenter.publish(blendable(1, now, far, false));
        until("frame 1 rendered", || {
            log.lock().unwrap().renders.len() == 1
        });
        presenter.publish(blendable(2, now, far, false));
        for _ in 0..4 {
            gate_tx.send(()).unwrap();
            std::thread::sleep(Duration::from_millis(20));
        }
        until("blended renders", || log.lock().unwrap().renders.len() >= 4);
        let log = log.lock().unwrap();
        let xs = &log.xs[1..];
        assert!(log.renders[1..].iter().all(|&f| f == 2));
        assert!(xs.iter().all(|&x| (1.0..2.0).contains(&x)), "{xs:?}");
        // Back-to-back renders can land within f32 resolution of alpha, so only require monotone.
        assert!(xs.windows(2).all(|w| w[0] <= w[1]), "rising: {xs:?}");
        assert!(xs.last() > xs.first(), "no progress: {xs:?}");
    }

    #[test]
    fn two_packets_with_different_origins_blend_in_the_newer_space() {
        let (presenter, log, gate_tx) = spawn_fake();
        let far = Duration::from_secs(10);
        let now = Instant::now();
        // World x = 1 around zero, then world x = 2 around 1024: halfway through the second tick.
        presenter.publish(blendable(1, now, far, false));
        until("frame 1 rendered", || {
            log.lock().unwrap().renders.len() == 1
        });
        let origin = Vec3::new(1024.0, 0.0, 0.0);
        let mut second = blendable(2, now.checked_sub(far / 2).unwrap(), far, false);
        let mut scene = (*second.scene).clone();
        let model = Mat4::from_translation(Vec3::new(2.0, 0.0, 0.0) - origin);
        scene.origin = origin;
        scene.meshes = Default::default();
        scene.meshes.push(mesh_at(model));
        second.scene = Arc::new(scene);
        second.blend = Some(Arc::new(BlendData {
            poses: vec![(KEY, model)],
            meshes: vec![Some(KEY)].into(),
            ..BlendData::default()
        }));
        presenter.publish(second);
        gate_tx.send(()).unwrap();
        until("a blended render", || {
            log.lock().unwrap().renders.len() >= 2
        });
        let log = log.lock().unwrap();
        assert_eq!(log.origins[1], origin);
        let midpoint = 1.5 - origin.x;
        assert!((log.xs[1] - midpoint).abs() < 0.05, "{:?}", log.xs);
    }

    #[test]
    fn a_rebased_tick_and_a_gap_snap_to_the_newer_pose() {
        for (second, rebased) in [(2, true), (3, false)] {
            let (presenter, log, gate_tx) = spawn_fake();
            let far = Duration::from_secs(10);
            let now = Instant::now();
            presenter.publish(blendable(1, now, far, false));
            until("frame 1 rendered", || {
                log.lock().unwrap().renders.len() == 1
            });
            presenter.publish(blendable(second, now, far, rebased));
            for _ in 0..3 {
                gate_tx.send(()).unwrap();
                std::thread::sleep(Duration::from_millis(15));
            }
            until("presents", || log.lock().unwrap().presents >= 3);
            let log = log.lock().unwrap();
            assert_eq!(log.xs, [1.0, second as f32], "one snapped render");
        }
    }

    #[test]
    fn a_settled_blend_stops_re_rendering() {
        let (presenter, log, gate_tx) = spawn_fake();
        let now = Instant::now();
        let tick = Duration::from_millis(1);
        presenter.publish(blendable(1, now, tick, false));
        until("frame 1 rendered", || {
            log.lock().unwrap().renders.len() == 1
        });
        presenter.publish(blendable(2, now, tick, false));
        std::thread::sleep(Duration::from_millis(30));
        for _ in 0..3 {
            gate_tx.send(()).unwrap();
        }
        until("presents", || log.lock().unwrap().presents >= 3);
        let settled = log.lock().unwrap().renders.len();
        for _ in 0..5 {
            gate_tx.send(()).unwrap();
        }
        until("more presents", || log.lock().unwrap().presents >= 8);
        let log = log.lock().unwrap();
        assert_eq!(log.renders.len(), settled, "no re-render once alpha is 1");
        assert_eq!(*log.xs.last().unwrap(), 2.0);
    }

    #[test]
    fn alpha_tracks_the_tick_and_clamps() {
        let at = Instant::now();
        let period = Duration::from_millis(100);
        let stamp = |period| {
            Some(TickStamp {
                at,
                period,
                rebased: false,
                input: None,
                motion: None,
            })
        };
        assert_eq!(alpha_at(at, None), 1.0);
        assert_eq!(alpha_at(at + period, stamp(Duration::ZERO)), 1.0);
        assert_eq!(alpha_at(at, stamp(period)), 0.0);
        assert_eq!(alpha_at(at + period / 2, stamp(period)), 0.5);
        assert_eq!(alpha_at(at + period * 3, stamp(period)), 1.0);
        let later = at + period;
        assert_eq!(
            alpha_at(
                at,
                Some(TickStamp {
                    at: later,
                    period,
                    rebased: false,
                    input: None,
                    motion: None,
                })
            ),
            1.0
        );
    }

    fn until(what: &str, mut done: impl FnMut() -> bool) {
        for _ in 0..500 {
            if done() {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("timed out waiting for {what}");
    }

    fn stamped(frame: u64, input: Option<Instant>) -> PresentPacket {
        PresentPacket {
            tick: Some(TickStamp {
                at: Instant::now(),
                period: Duration::from_millis(16),
                rebased: false,
                input,
                motion: None,
            }),
            ..packet(frame)
        }
    }

    fn armed_trace() -> PresentTrace {
        PresentTrace {
            presents: 0,
            distinct: 0,
            repeats: 0,
            gaps: 0,
            rebased: 0,
            blended: 0,
            skips: 0,
            last_frame: None,
            waits_ms: Vec::new(),
            window_start: None,
            pending_input: None,
            input_ms: Vec::new(),
            latched: 0,
            latch_ms: Vec::new(),
            frame_latency: None,
        }
    }

    #[test]
    fn a_replaced_packet_hands_its_older_input_to_the_next_across_a_gap() {
        let t0 = Instant::now();
        let t1 = t0 + Duration::from_millis(4);
        let mut next = stamped(5, Some(t1));
        // Frame 2 → 5 is a gap: the early return must not lose the older arrival.
        merge_replaced(stamped(2, Some(t0)), &mut next, FrameIndex(2));
        assert_eq!(next.tick.unwrap().input, Some(t0));
        let mut unstamped = stamped(6, None);
        merge_replaced(stamped(5, Some(t1)), &mut unstamped, FrameIndex(5));
        assert_eq!(unstamped.tick.unwrap().input, Some(t1));
    }

    #[test]
    fn the_first_present_of_a_frame_takes_one_input_sample() {
        let t0 = Instant::now();
        let mut trace = armed_trace();
        let tick = |input| TickStamp {
            at: t0,
            period: Duration::from_millis(16),
            rebased: false,
            input,
            motion: None,
        };
        trace.note_tick(FrameIndex(3), tick(Some(t0)));
        let wait = Duration::from_millis(1);
        // A present of another frame takes none.
        trace.note_present(FrameIndex(2), wait, false, t0 + Duration::from_millis(5));
        assert!(trace.input_ms.is_empty());
        trace.note_present(FrameIndex(3), wait, false, t0 + Duration::from_millis(10));
        trace.note_present(FrameIndex(3), wait, false, t0 + Duration::from_millis(26));
        assert_eq!(trace.input_ms.len(), 1);
        assert!((trace.input_ms[0] - 10.0).abs() < 1e-6);
    }

    #[test]
    fn presenter_types_are_send() {
        fn assert_send<T: Send>() {}
        assert_send::<PresentPacket>();
        assert_send::<PresenterNote>();
        assert_send::<Presenter>();
    }

    /// Packets 1–3 published while the loop is blocked in `present` collapse to the newest, and the
    /// later presents repeat it without rendering again.
    #[test]
    fn the_newest_packet_wins_and_a_repeat_present_does_not_re_render() {
        let log = Arc::new(Mutex::new(Log::default()));
        let (gate_tx, gate) = mpsc::channel();
        let presenter = Presenter::spawn(
            Box::new(Fake {
                log: Arc::clone(&log),
                gate,
            }),
            None,
        );
        presenter.publish(packet(0));
        until("frame 0 rendered", || log.lock().unwrap().renders == [0]);
        for frame in 1..=3 {
            presenter.publish(packet(frame));
        }
        gate_tx.send(()).unwrap();
        until("frame 3 rendered", || log.lock().unwrap().renders == [0, 3]);
        for _ in 0..3 {
            gate_tx.send(()).unwrap();
        }
        until("repeat presents", || log.lock().unwrap().presents >= 4);
        assert_eq!(
            log.lock().unwrap().renders,
            [0, 3],
            "1 and 2 were superseded"
        );
        drop(gate_tx);
        drop(presenter);
    }

    /// A load starts over at frame 0, so the frame index alone does not say that a packet is old.
    #[test]
    fn the_same_frame_of_another_world_is_rendered_once() {
        let (presenter, log, gate_tx) = spawn_fake();
        let loaded = |world| PresentPacket { world, ..packet(0) };
        presenter.publish(loaded(0));
        until("the first world rendered", || {
            log.lock().unwrap().renders.len() == 1
        });
        presenter.publish(loaded(1));
        for _ in 0..3 {
            gate_tx.send(()).unwrap();
        }
        until("the second world rendered", || {
            log.lock().unwrap().renders.len() == 2
        });
        // Idle for a while, then the same world and frame again: the image is settled.
        std::thread::sleep(IDLE_WAIT * 3);
        presenter.publish(loaded(1));
        for _ in 0..5 {
            gate_tx.send(()).unwrap();
        }
        until("repeat presents", || log.lock().unwrap().presents >= 6);
        assert_eq!(log.lock().unwrap().renders, [0, 0]);
        drop(gate_tx);
        drop(presenter);
    }

    /// A paused host edits its world without a tick, so the frame index stays.
    #[test]
    fn an_edit_of_the_same_frame_is_rendered_once() {
        let (presenter, log, gate_tx) = spawn_fake();
        let edited = |edits| PresentPacket { edits, ..packet(0) };
        presenter.publish(edited(0));
        until("the first image rendered", || {
            log.lock().unwrap().renders.len() == 1
        });
        presenter.publish(edited(1));
        for _ in 0..3 {
            gate_tx.send(()).unwrap();
        }
        until("the edit rendered", || {
            log.lock().unwrap().renders.len() == 2
        });
        // Idle for a while, then the same edit again: the image is settled.
        std::thread::sleep(IDLE_WAIT * 3);
        presenter.publish(edited(1));
        for _ in 0..5 {
            gate_tx.send(()).unwrap();
        }
        until("repeat presents", || log.lock().unwrap().presents >= 6);
        assert_eq!(log.lock().unwrap().renders, [0, 0]);
        drop(gate_tx);
        drop(presenter);
    }

    /// A restore brings back an earlier frame index with other contents, and counts as no edit.
    #[test]
    fn the_same_frame_of_another_timeline_is_rendered_once() {
        let (presenter, log, gate_tx) = spawn_fake();
        let run = |timeline| PresentPacket {
            timeline,
            ..packet(0)
        };
        presenter.publish(run(0));
        until("the first timeline rendered", || {
            log.lock().unwrap().renders.len() == 1
        });
        presenter.publish(run(1));
        for _ in 0..3 {
            gate_tx.send(()).unwrap();
        }
        until("the second timeline rendered", || {
            log.lock().unwrap().renders.len() == 2
        });
        // Idle for a while, then the same image again: it is settled.
        std::thread::sleep(IDLE_WAIT * 3);
        presenter.publish(run(1));
        for _ in 0..5 {
            gate_tx.send(()).unwrap();
        }
        until("repeat presents", || log.lock().unwrap().presents >= 6);
        assert_eq!(log.lock().unwrap().renders, [0, 0]);
        drop(gate_tx);
        drop(presenter);
    }

    #[test]
    fn two_timelines_never_blend_or_merge_their_cuts() {
        let now = Instant::now();
        let old = pair(1, now, &[KEY_B]);
        let other = PresentPacket {
            timeline: 1,
            ..pair(2, now, &[])
        };
        assert!(blend_source(Some(&old), &other, FrameIndex(2)).is_none());

        let mut next = other;
        let covers = merge_replaced(old, &mut next, FrameIndex(1));
        assert_eq!(covers, FrameIndex(2), "the chain restarts");
        assert!(next.blend.unwrap().snaps.is_empty(), "no cut crosses");
    }

    #[test]
    fn two_worlds_never_blend_or_merge_their_cuts() {
        let now = Instant::now();
        let in_world = |world, packet: PresentPacket| PresentPacket { world, ..packet };
        let old = pair(1, now, &[KEY_B]);
        let same = in_world(0, pair(2, now, &[]));
        let other = in_world(1, pair(2, now, &[]));
        assert!(blend_source(Some(&old), &same, FrameIndex(2)).is_some());
        assert!(blend_source(Some(&old), &other, FrameIndex(2)).is_none());

        let mut next = in_world(1, pair(2, now, &[]));
        let covers = merge_replaced(old, &mut next, FrameIndex(1));
        assert_eq!(covers, FrameIndex(2), "the chain restarts");
        assert!(next.blend.unwrap().snaps.is_empty(), "no cut crosses");
    }

    #[test]
    fn a_failure_is_noted_once_in_each_loaded_world() {
        struct Failing(Arc<Mutex<Log>>);
        impl PresentBackend for Failing {
            fn render(&mut self, packet: &PresentPacket) -> Result<(), Diagnostic> {
                self.0.lock().unwrap().renders.push(packet.frame.0);
                Err(Diagnostic::new(code::RENDER_READBACK_FAILED, "failing"))
            }
            fn present(&mut self) -> Result<PresentOutcome, Diagnostic> {
                Ok(PresentOutcome::Presented)
            }
            fn probe_resolve(&self) -> Option<ProbeResolve> {
                None
            }
            fn reload_shader(&mut self, _: &str, _: String) -> Result<u64, Diagnostic> {
                Ok(0)
            }
            fn idle(&self) -> bool {
                false
            }
        }
        let log = Arc::new(Mutex::new(Log::default()));
        let presenter = Presenter::spawn(Box::new(Failing(Arc::clone(&log))), None);
        // The last packet only shows that the one before it has been reported.
        for (renders, world) in [(1, 0), (2, 0), (3, 1), (4, 1)] {
            presenter.publish(PresentPacket {
                world,
                ..packet(renders as u64)
            });
            until("the packet rendered", || {
                log.lock().unwrap().renders.len() == renders
            });
        }
        let notes = presenter.take_notes();
        assert_eq!(notes.len(), 2, "one for each world: {notes:?}");
    }

    #[test]
    fn a_fatal_render_error_is_a_fault_note_and_presenting_stops() {
        assert_presenter_ends_on(code::RENDER_DEVICE_LOST);
    }

    #[test]
    fn a_stalled_gpu_ends_the_presenter() {
        assert_presenter_ends_on(code::RENDER_GPU_STALLED);
    }

    fn assert_presenter_ends_on(fatal: DiagnosticCode) {
        struct Dying(Arc<Mutex<Log>>, DiagnosticCode);
        impl PresentBackend for Dying {
            fn render(&mut self, _: &PresentPacket) -> Result<(), Diagnostic> {
                Err(Diagnostic::new(self.1, "gone"))
            }
            fn present(&mut self) -> Result<PresentOutcome, Diagnostic> {
                self.0.lock().unwrap().presents += 1;
                Ok(PresentOutcome::Presented)
            }
            fn probe_resolve(&self) -> Option<ProbeResolve> {
                None
            }
            fn reload_shader(&mut self, _: &str, _: String) -> Result<u64, Diagnostic> {
                Ok(0)
            }
            fn idle(&self) -> bool {
                false
            }
        }
        let log = Arc::new(Mutex::new(Log::default()));
        let presenter = Presenter::spawn(Box::new(Dying(Arc::clone(&log), fatal)), None);
        presenter.publish(packet(0));
        let mut notes = Vec::new();
        until("a fault note", || {
            notes.extend(presenter.take_notes());
            !notes.is_empty()
        });
        assert!(matches!(&notes[0], PresenterNote::Fault(d) if d.code == fatal));
        assert_eq!(log.lock().unwrap().presents, 0);
    }

    #[test]
    fn only_a_stalled_backend_is_kept_at_close() {
        struct Held {
            stalled: bool,
            dropped: Arc<AtomicBool>,
        }
        impl Drop for Held {
            fn drop(&mut self) {
                self.dropped.store(true, Ordering::Release);
            }
        }
        impl PresentBackend for Held {
            fn render(&mut self, _: &PresentPacket) -> Result<(), Diagnostic> {
                Ok(())
            }
            fn present(&mut self) -> Result<PresentOutcome, Diagnostic> {
                Ok(PresentOutcome::Presented)
            }
            fn probe_resolve(&self) -> Option<ProbeResolve> {
                None
            }
            fn reload_shader(&mut self, _: &str, _: String) -> Result<u64, Diagnostic> {
                Ok(0)
            }
            fn idle(&self) -> bool {
                false
            }
            fn stalled(&self) -> bool {
                self.stalled
            }
        }
        for stalled in [false, true] {
            let dropped = Arc::new(AtomicBool::new(false));
            let backend = Held {
                stalled,
                dropped: Arc::clone(&dropped),
            };
            drop(Presenter::spawn(Box::new(backend), None));
            assert_eq!(
                dropped.load(Ordering::Acquire),
                !stalled,
                "stalled: {stalled}"
            );
        }
    }

    #[test]
    fn a_new_tick_names_the_backends_refused_meshes() {
        const REFUSED: RefusedMesh = RefusedMesh {
            hash: 7,
            level: 0,
            vertices: 3_000_000,
            indices: 3,
        };
        struct Refusing(Vec<RefusedMesh>);
        impl PresentBackend for Refusing {
            fn render(&mut self, _: &PresentPacket) -> Result<(), Diagnostic> {
                Ok(())
            }
            fn present(&mut self) -> Result<PresentOutcome, Diagnostic> {
                Ok(PresentOutcome::Skipped)
            }
            fn probe_resolve(&self) -> Option<ProbeResolve> {
                None
            }
            fn reload_shader(&mut self, _: &str, _: String) -> Result<u64, Diagnostic> {
                Ok(0)
            }
            fn idle(&self) -> bool {
                false
            }
            fn refused_meshes(&self) -> Vec<RefusedMesh> {
                self.0.clone()
            }
        }
        let presenter = Presenter::spawn(Box::new(Refusing(vec![REFUSED])), None);
        presenter.publish(packet(0));
        let mut notes = Vec::new();
        until("a refused-mesh note", || {
            notes.extend(presenter.take_notes());
            !notes.is_empty()
        });
        assert!(matches!(&notes[0], PresenterNote::RefusedMeshes(m) if *m == [REFUSED]));

        let (presenter, log, gate) = spawn_fake();
        presenter.publish(packet(0));
        until("a render", || !log.lock().unwrap().renders.is_empty());
        gate.send(()).unwrap();
        until("a present", || log.lock().unwrap().presents > 0);
        assert!(presenter.take_notes().is_empty());
        drop(gate);
    }

    /// A latch whose camera sits at x = yaw extra; one count is one degree.
    struct StubLatch;

    impl CameraLatch for StubLatch {
        fn resolve(&self, extra: [f32; 2]) -> Option<crate::blend::CameraBlend> {
            Some(crate::blend::CameraBlend {
                key: KEY,
                model: Mat4::from_translation(Vec3::new(extra[0], 0.0, 0.0)),
                fov_y_deg: None,
                ortho_height: None,
                near: 0.1,
                far: 100.0,
                aspect: 1.0,
            })
        }
        fn look_from_counts(&self, dx: f32, dy: f32) -> [f32; 2] {
            [dx, dy]
        }
    }

    fn latched_packet(frame: u64, cut: [f64; 2]) -> PresentPacket {
        PresentPacket {
            tick: Some(TickStamp {
                at: Instant::now(),
                period: Duration::from_secs(1_000_000_000),
                rebased: false,
                input: None,
                motion: Some(cut),
            }),
            camera_latch: Some(Arc::new(StubLatch)),
            ..packet(frame)
        }
    }

    fn spawn_latched(look: &Arc<LookMotion>) -> (Presenter, Arc<Mutex<Log>>, mpsc::Sender<()>) {
        let log = Arc::new(Mutex::new(Log::default()));
        let (gate_tx, gate) = mpsc::channel();
        let presenter = Presenter::spawn(
            Box::new(Fake {
                log: Arc::clone(&log),
                gate,
            }),
            Some(Arc::clone(look)),
        );
        (presenter, log, gate_tx)
    }

    #[test]
    fn the_latch_applies_only_the_motion_past_the_cut_and_only_once() {
        let look = LookMotion::new();
        look.set_locked(true);
        look.store([10.0, 0.0], None);
        let (presenter, log, gate_tx) = spawn_latched(&look);
        presenter.publish(latched_packet(1, [10.0, 0.0]));
        until("frame 1 rendered", || {
            log.lock().unwrap().renders.len() == 1
        });
        // Everything the tick consumed is cut: the tick's own camera, no double count.
        assert_eq!(log.lock().unwrap().cam_xs, [0.0]);
        look.store([15.0, 0.0], None);
        gate_tx.send(()).unwrap();
        until("latched render", || log.lock().unwrap().renders.len() == 2);
        assert_eq!(log.lock().unwrap().cam_xs, [0.0, 5.0]);
        for _ in 0..3 {
            gate_tx.send(()).unwrap();
        }
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(
            log.lock().unwrap().renders.len(),
            2,
            "no new motion, no render"
        );
        drop(gate_tx);
    }

    #[test]
    fn an_unlocked_pointer_is_never_latched() {
        let look = LookMotion::new();
        look.store([15.0, 0.0], None);
        let (presenter, log, gate_tx) = spawn_latched(&look);
        presenter.publish(latched_packet(1, [10.0, 0.0]));
        until("frame 1 rendered", || {
            log.lock().unwrap().renders.len() == 1
        });
        for _ in 0..3 {
            gate_tx.send(()).unwrap();
        }
        std::thread::sleep(Duration::from_millis(100));
        let log = log.lock().unwrap();
        assert_eq!((log.renders.len(), log.cam_xs[0]), (1, 0.0));
        drop(gate_tx);
    }

    #[test]
    fn a_render_without_extra_look_clears_the_oldest_arrival() {
        let look = LookMotion::new();
        look.store([15.0, 0.0], Some(Instant::now()));
        let (presenter, log, gate_tx) = spawn_latched(&look);
        // Unlocked: the render is not latched, but it still consumes the arrival.
        presenter.publish(latched_packet(1, [10.0, 0.0]));
        until("frame 1 rendered", || {
            log.lock().unwrap().renders.len() == 1
        });
        assert_eq!(look.load().oldest, None);
        drop(gate_tx);
        drop(presenter);
    }
}
