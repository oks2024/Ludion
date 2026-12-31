//! The profile driver: sim per-system timings, GPU per-pass timings, and frame totals, as one report.
//!
//! [`profile_scene`] loads a scene, drives it for a warmup then N measured frames, and combines
//! three measurements into a [`ProfileReport`]: the sim schedule's per-system wall time (through the
//! clock-free [`ScheduleObserver`] seam), the render pipeline's per-pass
//! GPU time (the existing `dump-timings` timestamp path), and the whole-frame total. Every number is
//! a **median** over the measured frames — the noise-resistant statistic for wall-clock timing on a
//! busy machine. It powers the `ludion profile` command: this is the *offline* driver, which loads a
//! scene file and needs no running host. Its live counterpart is
//! [`perf_live`](crate::perf_live) — same report shape ([`ludion_protocol::perf`], re-exported here),
//! measured over the frames a running engine is already producing.
//!
//! # Wall-clock sites
//!
//! This module is one of `ludion-engine`'s three sanctioned wall-clock sites, with
//! [`live`](crate::live)'s tick scheduler and [`perf_live`](crate::perf_live)'s `Span`. Like the
//! tick scheduler, the measurement is pure **observation**: the
//! [`ScheduleObserver`] it attaches cannot mutate sim state, so a
//! profiled run's [`WorldHash`](Engine::world_hash) is bit-identical to an unprofiled one (asserted
//! by the `observer_does_not_change_world_hash` test below). The crate's clippy denylist bans
//! [`std::time::Instant::now`] everywhere; the functions here that call it — and `LoadClock`,
//! `SpanClock` and `ExtractClock`, the implementors of the clock-free observers — scope an `allow` with that rationale,
//! exactly as `live.rs` does for the tick clock.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use ludion_core::codes::code;
use ludion_core::diagnostics::Diagnostic;
use ludion_core::suggest;
use ludion_ecs::ScheduleObserver;
use ludion_protocol::Command;
use ludion_protocol::command::SimStepParams;
use ludion_protocol::perf::{
    AssemblyProfile, AssetLoadCounters, CheckpointProfile, CullViewProfile, CullingProfile,
    ExposureProfile, ExtractPhaseTiming, ExtractProfile, LoadProfile, LodRadiusProfile,
    ProfileSamples, SkinProfile,
};
use ludion_renderer::{
    CullViewCount, FrameSegments, FrameSinks, LodRadii, MeterReading, StreamReadback,
};
use ludion_sim::RunState;
use serde::Deserialize;

use crate::commands::collapse;
use crate::extract_observer::{AssemblyCounts, ExtractObserver, ExtractPhase, SkinCounts};
use crate::load_observer::{LoadKind, LoadObserver, LoadPhase};
use crate::perf_live::{CheckpointSample, reduce_checkpoints};
use crate::replay::{
    DriveHook, Keyframes, PlainDrive, drive_actions_with, prepare_replay, require_monotonic_frames,
    resolve_window, total_frames,
};
use crate::{Engine, EngineBuilder};

/// The resolution the profile renders at when collecting GPU pass timings — the engine's ≥1080p
/// target, so the per-pass numbers reflect a real frame, not a toy one.
const PROFILE_SIZE: (u32, u32) = (1920, 1080);

// The report shapes are wire types: `profile.capture` answers with the very same structures this
// offline driver writes, so they live in `ludion-protocol` and are re-exported here (and from the
// crate root) — one shape, two producers, no parallel definition to drift.
pub use ludion_protocol::perf::{
    ClusterProfile, CompositeTiming, DecalProfile, GpuProfile, LocalShadowProfile, PassTiming,
    ProfileReport, QualityProfile, SimProfile, SunCascadeProfile, SunCascadeSliceProfile,
    SystemTiming, TimingTail, WholeFrameCullView, WholeFrameProfile,
};

/// Profiles the scene at `path`: warmup, then `frames` measured frames, returning the median report.
///
/// Loads the scene through the built-in registry (the CLI construction path), drives the sim with a
/// timing [`ScheduleObserver`], then collects GPU per-pass timings by rendering the extracted scene
/// `frames` more times. `scale` is the caller's explicit render scale, which beats the one `quality`
/// carries; `None` — the ordinary case — measures at whatever quality asks for, which is native at
/// every preset but `low`. Either way a budget calibrated at one extent does not transfer to
/// another, so the pixel count is part of what the report describes. A missing GPU is not an error —
/// the sim section is still measured and the GPU section reports `available: false`.
///
/// `anti_aliasing` is the caller's host-level mode; `None` leaves the engine's default (`Off`).
///
/// `quality` is this machine's render quality ([`resolve_startup_quality`](crate::resolve_startup_quality)):
/// it decides which optional effects the measured frames render, how hard each works, and — absent a
/// `scale` — how many pixels they cover. It is reported back in [`ProfileReport::quality`] so a
/// number is never read as if it had been paid at another setting.
///
/// # Errors
/// A `Vec<Diagnostic>`: `L1015`/`L1001`–`L1014` for a scene that cannot be read or validated,
/// `L1101`/`L2101`… if the world cannot be extracted, `L2004`/`L2005` for a GPU device/readback
/// failure (a *missing* adapter, `L2003`, is handled gracefully, not returned).
///
/// # Example
/// ```no_run
/// use std::path::Path;
/// use ludion_engine::profile_scene;
///
/// // 5 warmup frames (discarded), then 60 measured, at the quality's own extent. On an
/// // adapterless host the GPU section reports `available: false`; the sim section is always
/// // measured.
/// let quality = ludion_engine::QualitySetting::default();
/// let options = ludion_engine::ProfileOptions::default();
/// let report = profile_scene(Path::new("scenes/main.yaml"), 60, 5, None, None, quality, options)?;
/// println!("frame total: {} ms", report.sim.frame_total_median_ms);
/// # Ok::<(), Vec<ludion_core::diagnostics::Diagnostic>>(())
/// ```
pub fn profile_scene(
    path: &Path,
    frames: u64,
    warmup: u64,
    scale: Option<ludion_renderer::RenderScale>,
    anti_aliasing: Option<ludion_renderer::AntiAliasing>,
    quality: crate::QualitySetting,
    options: ProfileOptions,
) -> Result<ProfileReport, Vec<Diagnostic>> {
    let root = path.parent().unwrap_or_else(|| Path::new("."));
    let mut engine = Engine::with_project_root(root);
    if let Some(scale) = scale {
        engine.set_render_scale(scale);
    }
    if let Some(mode) = anti_aliasing {
        engine.set_anti_aliasing(mode);
    }
    engine.set_quality(quality);
    let source = ludion_assets::read_typed(path).map_err(|error| {
        vec![
            Diagnostic::new(
                code::SCENE_IO,
                format!("could not read `{}`: {error}", path.display()),
            )
            .with_help(ludion_assets::link_help(
                &error,
                "check the path (relative to the current directory) and permissions",
            )),
        ]
    })?;
    engine.observe_load();
    engine.load_inline_scene(&source)?;

    profile_engine_with(
        &mut engine,
        path.display().to_string(),
        frames,
        warmup,
        options,
    )
}

/// Profiles an already-constructed, scene-loaded [`Engine`]: warmup, then `frames` measured frames,
/// returning the median report labelled `scene`.
///
/// This is the driver shared by both hosts. [`profile_scene`] builds a built-in-registry engine and
/// calls it; `ludion::run`'s in-process `--profile` mode builds the *game's* engine
/// ([`EngineBuilder`] — its components, systems, and default scene) and calls it
/// with the same loop, so a game's own systems appear in [`SimProfile::systems`] instead of only the
/// engine-registered ones. The [`ScheduleObserver`] seam and median statistics stay single-sourced here.
///
/// # Errors
/// A `Vec<Diagnostic>`: `L4007` if a system panics, `L4023` for a paused sim, `L1101`/`L2101`… if
/// the world cannot be extracted, `L2004`/`L2005` for a GPU device/readback failure (a *missing*
/// adapter, `L2003`, is handled gracefully — the sim section is still measured and the GPU section
/// reports `available: false`).
///
/// # Example
/// ```no_run
/// use ludion_engine::{profile_engine, Engine};
///
/// let mut engine = Engine::new();
/// engine.load_inline_scene("format: 1\nentities: []\n").unwrap();
/// let report = profile_engine(&mut engine, "inline".to_string(), 60, 5)?;
/// println!("frame total: {} ms", report.sim.frame_total_median_ms);
/// # Ok::<(), Vec<ludion_core::diagnostics::Diagnostic>>(())
/// ```
pub fn profile_engine(
    engine: &mut Engine,
    scene: String,
    frames: u64,
    warmup: u64,
) -> Result<ProfileReport, Vec<Diagnostic>> {
    profile_engine_with(engine, scene, frames, warmup, ProfileOptions::default())
}

/// Optional sections of a profile run, each off by default.
#[derive(Debug, Clone, Copy, Default)]
pub struct ProfileOptions {
    /// Run [`profile_whole_frame`] after every other section and fill
    /// [`ProfileReport::whole_frame`]. Its ticks follow the other sections', so a caller that counts
    /// ticks after the profile sees more of them when this is on.
    pub whole_frame: bool,
    /// With `whole_frame`, time every second frame's GPU passes for the span and queue-latency
    /// columns; those frames are left out of the composites a budget reads.
    pub whole_frame_gpu_span: bool,
}

/// [`profile_engine`] with its optional sections chosen by `options`: the one profile loop, which
/// `profile_engine` calls with [`ProfileOptions::default`].
///
/// # Errors
/// As [`profile_engine`].
///
/// # Example
/// ```no_run
/// use ludion_engine::{profile_engine_with, Engine, ProfileOptions};
///
/// let mut engine = Engine::new();
/// engine.load_inline_scene("format: 1\nentities: []\n").unwrap();
/// let options = ProfileOptions {
///     whole_frame: true,
///     ..ProfileOptions::default()
/// };
/// let report = profile_engine_with(&mut engine, "inline".to_string(), 60, 5, options)?;
/// if let Some(whole) = &report.whole_frame {
///     println!("serial median: {} ms", whole.serial.median_ms);
/// }
/// # Ok::<(), Vec<ludion_core::diagnostics::Diagnostic>>(())
/// ```
pub fn profile_engine_with(
    engine: &mut Engine,
    scene: String,
    frames: u64,
    warmup: u64,
    options: ProfileOptions,
) -> Result<ProfileReport, Vec<Diagnostic>> {
    if frames == 0 {
        return Err(vec![
            Diagnostic::new(
                code::REPLAY_FRAME_WINDOW,
                "profile measured no frame: `frames` is 0, so every median would be an empty column",
            )
            .with_help("measure at least one frame (`--frames 1` or more)"),
        ]);
    }
    let load = measure_load(engine)?;
    let (sim, samples, sections) = profile_sim(engine, frames, warmup).map_err(|d| vec![d])?;
    let cluster = profile_cluster(engine, frames, warmup).map_err(|d| vec![d])?;
    let local_shadows = profile_local_shadows(engine).map_err(|d| vec![d])?;
    let sun_cascades = profile_sun_cascades(engine).map_err(|d| vec![d])?;
    let decals = profile_decals(engine).map_err(|d| vec![d])?;
    let (gpu, culling, exposure) = profile_gpu(engine, frames, warmup).map_err(|d| vec![d])?;
    let whole_frame = if options.whole_frame {
        let timing = if options.whole_frame_gpu_span {
            WholeFrameTiming::Span
        } else {
            WholeFrameTiming::Off
        };
        profile_whole_frame(engine, frames, warmup, timing).map_err(|d| vec![d])?
    } else {
        None
    };

    Ok(ProfileReport {
        scene,
        warmup_frames: warmup,
        measured_frames: frames,
        // Which effects the GPU numbers above paid for, from the host that owns the setting. Two
        // reports taken at different qualities are not comparable, and only the report can say so.
        quality: Some(engine.quality().descriptor(engine.anti_aliasing())),
        sim,
        gpu,
        // The offline driver delivers no frames, so it has no transport to measure — that section
        // stays absent. Its raw per-frame samples, unlike transport, are entirely its own to take:
        // `profile_sim` below fills them, so a `--perfetto` export needs no `--attach`.
        transport: None,
        cluster: Some(cluster),
        local_shadows: Some(local_shadows),
        sun_cascades: Some(sun_cascades),
        decals,
        load,
        probes: engine.probe_profile(),
        culling,
        skin: sections.skin,
        extract: sections.extract,
        assembly: sections.assembly,
        exposure,
        checkpoints: sections.checkpoints,
        whole_frame,
        samples: Some(samples),
    })
}

/// Warmup frames as a fraction of the measured count, clamped so a tiny `frames` still warms once and
/// a large one never pays more than a modest fixed settling cost. Shared by every host that drives the
/// profile loop, so warmup is calibrated identically whether the run comes from the CLI or a game's own
/// `--profile`.
pub fn warmup_for(frames: u64) -> u64 {
    (frames / 4).clamp(1, 30)
}

/// Closes the load measurement: one rendered first frame (the first decode of every sprite and mesh
/// asset happens in its extract; the renderer's creation, uploads and GI bake follow), then the
/// observer is detached and reduced to a [`LoadProfile`]. `None` when no observer was attached — an
/// unobserved host reads no clock for loading. A host with no GPU adapter (`L2003`) still gets its
/// sim-side load: the render phases it never reached report absent.
///
/// The frame is a pure world read, so it is hash-safe; it also means the warmup that follows starts
/// warm.
fn measure_load(engine: &mut Engine) -> Result<Option<LoadProfile>, Vec<Diagnostic>> {
    if !engine.load_observed() {
        return Ok(None);
    }
    let (width, height) = PROFILE_SIZE;
    match engine.render_image(width, height, false) {
        Ok(_) => {}
        Err(diagnostics) if matches!(diagnostics.as_slice(), [only] if only.code == code::RENDER_NO_ADAPTER) =>
            {}
        Err(diagnostics) => return Err(diagnostics),
    }
    Ok(finish_load(engine))
}

/// Detaches the engine's load observer and reduces it to a [`LoadProfile`]; `None` when no
/// [`LoadClock`] was attached.
pub(crate) fn finish_load(engine: &mut Engine) -> Option<LoadProfile> {
    let observer = engine.take_load_observer()?;
    let observer: Box<dyn std::any::Any> = observer;
    observer
        .downcast::<LoadClock>()
        .ok()
        .map(|clock| clock.finish())
}

/// The wall-clock [`LoadObserver`]: attributes **exclusive** time to each phase (a nested phase's
/// span is subtracted from its parent's) and counts decodes and reuse per asset kind.
#[derive(Default)]
pub(crate) struct LoadClock {
    origin: Option<Instant>,
    stack: Vec<(LoadPhase, Instant, Duration)>,
    last_end: Option<Instant>,
    scene: Duration,
    docs: Duration,
    mesh: Duration,
    texture: Duration,
    other: Duration,
    // The render phases are `Some` once they have begun, so a run that never reached one (no
    // adapter, no `GiVolume`) reports it absent rather than zero.
    first_frame: Option<Duration>,
    voxelize: Option<Duration>,
    renderer_init: Option<Duration>,
    gpu_upload: Option<Duration>,
    gi_bake: Option<Duration>,
    probe_bake: Option<Duration>,
    decoded: [u64; 9],
    cooked: [u64; 9],
    reused: [u64; 9],
    bytes: [u64; 9],
    seen: BTreeSet<(usize, String)>,
}

impl LoadClock {
    fn index(kind: LoadKind) -> usize {
        LoadKind::ALL
            .iter()
            .position(|k| *k == kind)
            .expect("ALL lists every kind")
    }

    /// The accumulator of a render phase, or `None` for the four always-present ones.
    fn optional_total(&mut self, phase: LoadPhase) -> Option<&mut Option<Duration>> {
        match phase {
            LoadPhase::FirstFrame => Some(&mut self.first_frame),
            LoadPhase::Voxelize => Some(&mut self.voxelize),
            LoadPhase::RendererInit => Some(&mut self.renderer_init),
            LoadPhase::GpuUpload => Some(&mut self.gpu_upload),
            LoadPhase::GiBake => Some(&mut self.gi_bake),
            LoadPhase::ProbeBake => Some(&mut self.probe_bake),
            LoadPhase::Scene
            | LoadPhase::Docs
            | LoadPhase::Mesh
            | LoadPhase::Texture
            | LoadPhase::Other => None,
        }
    }

    fn finish(self) -> LoadProfile {
        let ms = |d: Duration| d.as_secs_f64() * 1000.0;
        LoadProfile {
            scene_ms: ms(self.scene),
            docs_ms: ms(self.docs),
            mesh_ms: ms(self.mesh),
            texture_ms: ms(self.texture),
            other_ms: ms(self.other),
            gpu_upload_ms: self.gpu_upload.map(ms),
            first_frame_ms: self.first_frame.map(ms),
            voxelize_ms: self.voxelize.map(ms),
            renderer_init_ms: self.renderer_init.map(ms),
            gi_bake_ms: self.gi_bake.map(ms),
            probe_bake_ms: self.probe_bake.map(ms),
            total_ms: match (self.origin, self.last_end) {
                (Some(origin), Some(end)) => ms(end.saturating_duration_since(origin)),
                _ => 0.0,
            },
            assets: LoadKind::ALL
                .iter()
                .enumerate()
                .map(|(i, kind)| AssetLoadCounters {
                    kind: kind.name().to_string(),
                    decoded: self.decoded[i],
                    cooked: self.cooked[i],
                    reused: self.reused[i],
                    bytes_read: self.bytes[i],
                })
                .collect(),
        }
    }
}

/// A [`ludion_renderer::FrameObserver`] that records the wall time of each `ProbeBake` span, in
/// order, and ignores every other phase.
#[derive(Default)]
pub(crate) struct SpanClock {
    started: Option<Instant>,
    pub(crate) spans: Vec<Duration>,
}

impl ludion_renderer::FrameObserver for SpanClock {
    fn fences(&self) -> bool {
        true
    }

    // Sanctioned wall-clock site (see the module docs).
    #[allow(clippy::disallowed_methods)]
    fn begin(&mut self, phase: ludion_renderer::FramePhase) {
        if phase == ludion_renderer::FramePhase::ProbeBake {
            self.started = Some(Instant::now());
        }
    }

    // Sanctioned wall-clock site (see the module docs).
    #[allow(clippy::disallowed_methods)]
    fn end(&mut self, phase: ludion_renderer::FramePhase) {
        if phase == ludion_renderer::FramePhase::ProbeBake
            && let Some(start) = self.started.take()
        {
            self.spans.push(start.elapsed());
        }
    }
}

/// A non-fencing [`ludion_renderer::FrameObserver`] that accumulates the wall time of each
/// top-level preparation phase of one frame, indexed in [`FramePhase::ALL`] order. A nested phase
/// (`ProbeBake` inside `Views`) is not timed on its own, so no time is counted twice.
///
/// [`FramePhase::ALL`]: ludion_renderer::FramePhase::ALL
#[derive(Default)]
pub(crate) struct PrepareClock {
    depth: usize,
    started: Option<Instant>,
    pub(crate) phases: [Duration; ludion_renderer::FramePhase::ALL.len()],
}

impl PrepareClock {
    /// Clears the accumulated phases for the next frame.
    pub(crate) fn reset(&mut self) {
        *self = Self::default();
    }

    fn ordinal(phase: ludion_renderer::FramePhase) -> usize {
        ludion_renderer::FramePhase::ALL
            .iter()
            .position(|p| *p == phase)
            .expect("ALL lists every phase")
    }
}

impl ludion_renderer::FrameObserver for PrepareClock {
    // Sanctioned wall-clock site (see the module docs).
    #[allow(clippy::disallowed_methods)]
    fn begin(&mut self, _phase: ludion_renderer::FramePhase) {
        if self.depth == 0 {
            self.started = Some(Instant::now());
        }
        self.depth += 1;
    }

    // Sanctioned wall-clock site (see the module docs).
    #[allow(clippy::disallowed_methods)]
    fn end(&mut self, phase: ludion_renderer::FramePhase) {
        self.depth = self.depth.saturating_sub(1);
        if self.depth == 0
            && let Some(start) = self.started.take()
        {
            self.phases[Self::ordinal(phase)] += start.elapsed();
        }
    }
}

impl LoadObserver for LoadClock {
    // Sanctioned wall-clock site (see the module docs).
    #[allow(clippy::disallowed_methods)]
    fn begin(&mut self, phase: LoadPhase) {
        let now = Instant::now();
        self.origin.get_or_insert(now);
        if let Some(total) = self.optional_total(phase) {
            total.get_or_insert(Duration::ZERO);
        }
        self.stack.push((phase, now, Duration::ZERO));
    }

    // Sanctioned wall-clock site (see the module docs).
    #[allow(clippy::disallowed_methods)]
    fn end(&mut self, phase: LoadPhase) {
        let Some((begun, start, child)) = self.stack.pop() else {
            return;
        };
        debug_assert_eq!(begun, phase, "load spans must nest");
        let phase = begun;
        let now = Instant::now();
        let elapsed = now.duration_since(start);
        let exclusive = elapsed.saturating_sub(child);
        match phase {
            LoadPhase::Scene => self.scene += exclusive,
            LoadPhase::Docs => self.docs += exclusive,
            LoadPhase::Mesh => self.mesh += exclusive,
            LoadPhase::Texture => self.texture += exclusive,
            LoadPhase::Other => self.other += exclusive,
            _ => {
                if let Some(total) = self.optional_total(phase) {
                    *total = Some(total.unwrap_or_default() + exclusive);
                }
            }
        }
        match self.stack.last_mut() {
            Some(parent) => parent.2 += elapsed,
            None => self.last_end = Some(now),
        }
    }

    fn decoded(&mut self, kind: LoadKind, key: &str, bytes: u64) {
        let i = Self::index(kind);
        self.decoded[i] += 1;
        self.bytes[i] += bytes;
        self.seen.insert((i, key.to_string()));
    }

    fn reused(&mut self, kind: LoadKind, key: &str) {
        let i = Self::index(kind);
        if self.seen.insert((i, key.to_string())) {
            self.reused[i] += 1;
        }
    }

    fn cooked(&mut self, kind: LoadKind, key: &str, bytes: u64) {
        let i = Self::index(kind);
        self.cooked[i] += 1;
        self.bytes[i] += bytes;
        self.seen.insert((i, key.to_string()));
    }
}

/// Accumulates one frame's per-system wall times through the clock-free observer seam.
///
/// [`before_system`](ScheduleObserver::before_system) stamps a start; the paired
/// [`after_system`](ScheduleObserver::after_system) records the elapsed span against the system name.
/// The vector is in run (registration) order and is cleared between frames by the driver loop.
///
/// Shared with the live profiler ([`perf_live`](crate::perf_live)), which attaches the same seam to
/// the live loop — one observer implementation, two drivers.
#[derive(Default)]
pub(crate) struct TimingObserver {
    started: Option<Instant>,
    pub(crate) frame: Vec<(&'static str, Duration)>,
    /// The first system's start this frame.
    pub(crate) first_before: Option<Instant>,
    /// The last system's end this frame.
    pub(crate) last_after: Option<Instant>,
    /// The schedule's own time between one system's end and the next one's start, summed.
    pub(crate) between: Duration,
}

impl TimingObserver {
    /// Clears the last frame's spans and stamps.
    pub(crate) fn reset(&mut self) {
        self.started = None;
        self.frame.clear();
        self.first_before = None;
        self.last_after = None;
        self.between = Duration::ZERO;
    }
}

impl ScheduleObserver for TimingObserver {
    // The profile driver is a sanctioned wall-clock site (see the module docs): measurement is
    // observation, output-only — it never enters sim state, so the WorldHash is provably unaffected.
    #[allow(clippy::disallowed_methods)]
    fn before_system(&mut self, _name: &'static str) {
        let now = Instant::now();
        match self.last_after {
            Some(last) => self.between += now - last,
            None => self.first_before = Some(now),
        }
        self.started = Some(now);
    }

    // Sanctioned wall-clock site, as in `before_system`: observation only.
    #[allow(clippy::disallowed_methods)]
    fn after_system(&mut self, name: &'static str) {
        let now = Instant::now();
        let elapsed = self.started.take().map(|s| now - s).unwrap_or_default();
        self.frame.push((name, elapsed));
        self.last_after = Some(now);
    }
}

/// The [`SimProfile::sequential`] entries, in report order — the fixed set of per-tick costs a
/// per-entity job system could never divide: hashing the world, extracting the render scene, and
/// draining one command through [`Engine::execute`].
pub const SEQUENTIAL_NAMES: [&str; 3] = ["world_hash", "extract", "command_drain"];

/// Measures one frame's [`SEQUENTIAL_NAMES`] costs, in that order.
///
/// All three run *after* the tick and outside the observer's per-system spans, so neither the
/// per-system medians nor the frame total contains any of them. None of the three touches sim state:
/// the hash and the extract only read the world (extract writes the CPU asset cache), and the drain
/// executes a **zero-tick** `sim.step` — the clone, dispatch, panic-check, reply, and record path a
/// host pays per tick, with the tick itself deliberately excluded because it is already
/// `frame_total_median_ms`. Live play hashes on request only; timing a hash the ordinary loop never
/// performs is the point (the replay oracle pays it per tick), and a hash is a pure read.
///
/// `sim.step` leaves the driver paused, so the run state is captured and restored — without that the
/// next measured frame would tick nothing. Being a real dispatch, it would also reach an active
/// recorder: a profiled run is never a recording one (every `profile_engine` caller drives its own
/// freshly built engine), and profiling one would put a zero-tick `SimStep` per frame in the `.lrp`.
// Sanctioned wall-clock site (see the module docs).
#[allow(clippy::disallowed_methods)]
fn measure_sequential(engine: &mut Engine) -> [Duration; 3] {
    let (width, height) = PROFILE_SIZE;

    let start = Instant::now();
    let _ = engine.world_hash();
    let hash = start.elapsed();

    let start = Instant::now();
    let _ = engine.extract_render_scene(width, height);
    let extract = start.elapsed();

    let run_state = engine.run_state();
    let start = Instant::now();
    let _ = engine.execute(Command::SimStep(SimStepParams {
        ticks: 0,
        hash: false,
    }));
    let drain = start.elapsed();
    match run_state {
        RunState::Running => engine.driver_mut().resume(),
        RunState::Paused => engine.driver_mut().pause(),
        RunState::Stepping { remaining } => engine.driver_mut().step(remaining),
    }

    [hash, extract, drain]
}

/// Drives the sim for `warmup` discarded then `frames` measured ticks, returning per-system,
/// sequential, and frame-total medians alongside the raw per-frame columns those medians were taken
/// over — the [`ProfileSamples`] a `--perfetto` export needs, so the offline driver can build a
/// timeline without an `--attach`.
///
/// # Errors
/// `L4007` as soon as a system panics, warm-up included; `L4023` for a paused sim.
fn profile_sim(
    engine: &mut Engine,
    frames: u64,
    warmup: u64,
) -> Result<(SimProfile, ProfileSamples, SimSections), Diagnostic> {
    let mut observer = TimingObserver::default();

    for _ in 0..warmup {
        observer.reset();
        let ran = engine.advance_observed(&mut observer);
        require_tick(engine, ran)?;
        // Warmed too: the first extract pays every asset cache miss in the scene.
        let _ = measure_sequential(engine);
    }

    // The measured extracts only; the caller's observer, if any, is put back below.
    let clock = ExtractClock::default();
    let previous = engine.take_extract_observer();
    engine.set_extract_observer(Some(Box::new(clock.clone())));
    engine.set_checkpoint_timing(true);

    let measured = measure_sim_window(engine, frames, &mut observer, &clock);

    engine.set_extract_observer(previous);
    let checkpoints = reduce_checkpoints(&engine.take_checkpoint_samples());
    engine.set_checkpoint_timing(false);
    let SimWindow {
        systems,
        per_sequential,
        frame_totals,
        frame_indices,
    } = measured?;
    // Extract is index 1 of `SEQUENTIAL_NAMES`.
    let mut sections = clock.into_profiles(&per_sequential[1]);
    sections.checkpoints = checkpoints;
    let (sim, samples) = reduce_sim(systems, per_sequential, frame_totals, frame_indices);
    Ok((sim, samples, sections))
}

/// The raw columns of [`profile_sim`]'s measured ticks.
#[derive(Default)]
struct SimWindow {
    systems: SystemColumns,
    per_sequential: [Vec<Duration>; SEQUENTIAL_NAMES.len()],
    frame_totals: Vec<Duration>,
    frame_indices: Vec<u64>,
}

/// [`profile_sim`]'s measured loop. It returns early on a panic, so what [`profile_sim`] arms on the
/// engine is disarmed there.
// Sanctioned wall-clock site: the frame-total `Instant::now` here measures observation only and
// never feeds a tick (see the module docs).
#[allow(clippy::disallowed_methods)]
fn measure_sim_window(
    engine: &mut Engine,
    frames: u64,
    observer: &mut TimingObserver,
    clock: &ExtractClock,
) -> Result<SimWindow, Diagnostic> {
    let mut window = SimWindow::default();
    for _ in 0..frames {
        observer.reset();
        let start = Instant::now();
        let ran = engine.advance_observed(observer);
        window.frame_totals.push(start.elapsed());
        // Before `measure_sequential`, whose `sim.step` would take the panic.
        require_tick(engine, ran)?;
        let frame = engine.frame().as_u64();
        window.frame_indices.push(frame);

        for (samples, elapsed) in window
            .per_sequential
            .iter_mut()
            .zip(measure_sequential(engine))
        {
            samples.push(elapsed);
        }
        clock.finish_extract();

        window.systems.push(frame, &observer.frame);
    }
    Ok(window)
}

/// Ends a profile that would time a stopped world, given whether the tick `ran`: after a panic
/// (`L4007`, the sim paused on a half-written world), or at a tick that did not run (`L4023`: the
/// sim is paused, and whoever stepped it may already have taken the panic).
fn require_tick(engine: &mut Engine, ran: bool) -> Result<(), Diagnostic> {
    if let Some(panic) = engine.take_system_panic() {
        Err(panic)
    } else if ran {
        Ok(())
    } else {
        Err(Diagnostic::new(
            code::PROFILE_CAPTURE_CANNOT_CLOSE,
            "the sim is paused: the tick did not run, and a profile cannot measure a stopped world",
        )
        .with_help("resume with `sim.resume`, or load the scene again if a system panicked"))
    }
}

/// The report sections [`profile_sim`] fills beside the sim columns: the extract walk's, and the
/// checkpoint timings of the measured ticks.
#[derive(Default)]
struct SimSections {
    skin: Option<SkinProfile>,
    extract: Option<ExtractProfile>,
    assembly: Option<AssemblyProfile>,
    checkpoints: Option<CheckpointProfile>,
}

/// One extract's wall time per phase, split pieces summed.
type PhaseRow = [Duration; ExtractPhase::ALL.len()];

/// What an [`ExtractClock`] collected: per measured extract, a row of phase times and the `Skin`
/// counters.
#[derive(Default)]
struct ExtractSamples {
    open: Option<(ExtractPhase, Instant)>,
    row: PhaseRow,
    rows: Vec<PhaseRow>,
    counts: Vec<SkinCounts>,
    assembly: Vec<AssemblyCounts>,
}

/// An [`ExtractObserver`] that times every phase and keeps the `Skin` counters. Cloned so the
/// profiler keeps a handle on what the engine's boxed copy collects.
#[derive(Clone, Default)]
struct ExtractClock(Arc<Mutex<ExtractSamples>>);

impl ExtractClock {
    /// Closes the row of the extract just measured; row `i` pairs with `per_sequential[1][i]`.
    fn finish_extract(&self) {
        let mut samples = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let row = std::mem::take(&mut samples.row);
        samples.rows.push(row);
        samples.open = None;
    }

    /// The `skin`, `extract` and `assembly` sections over the collected extracts. `extract_spans`
    /// are the whole-extract wall times, one per row; `skin` is `None` when no extract drew a
    /// skinned instance, `assembly` when none posed an assembly, and `extract` when none was
    /// measured.
    fn into_profiles(self, extract_spans: &[Duration]) -> SimSections {
        let samples = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let phase_column = |phase: ExtractPhase| -> Vec<Duration> {
            let index = ExtractPhase::ALL
                .iter()
                .position(|p| *p == phase)
                .unwrap_or(0);
            samples.rows.iter().map(|row| row[index]).collect()
        };

        let extract = (!samples.rows.is_empty()).then(|| {
            let phases = ExtractPhase::ALL
                .iter()
                .map(|&phase| ExtractPhaseTiming {
                    phase: phase.name().to_string(),
                    median_ms: median_ms(&mut phase_column(phase)),
                })
                .collect();
            let mut outside: Vec<Duration> = samples
                .rows
                .iter()
                .zip(extract_spans)
                .map(|(row, span)| span.saturating_sub(row.iter().sum()))
                .collect();
            ExtractProfile {
                sampled_frames: samples.rows.len() as u64,
                phases,
                outside_median_ms: median_ms(&mut outside),
            }
        });

        let skin = (!samples.counts.iter().all(|c| c.instances == 0)).then(|| {
            let column = |f: fn(&SkinCounts) -> f64| -> f64 {
                let mut values: Vec<f64> = samples.counts.iter().map(f).collect();
                median_f64(&mut values)
            };
            SkinProfile {
                pose_median_ms: median_ms(&mut phase_column(ExtractPhase::Skin)),
                sampled_frames: samples.counts.len() as u64,
                instances_median: column(|c| f64::from(c.instances)),
                palettes_sampled_median: column(|c| f64::from(c.palettes_sampled)),
                palettes_reused_median: column(|c| f64::from(c.palettes_reused)),
                palettes_shared_median: column(|c| f64::from(c.palettes_shared)),
                joints_sampled_median: column(|c| c.joints_sampled as f64),
            }
        });
        let assembly = (!samples.assembly.iter().all(|c| c.instances == 0)).then(|| {
            let column = |f: fn(&AssemblyCounts) -> u32| -> f64 {
                let mut values: Vec<f64> =
                    samples.assembly.iter().map(|c| f64::from(f(c))).collect();
                median_f64(&mut values)
            };
            AssemblyProfile {
                sampled_frames: samples.assembly.len() as u64,
                instances_median: column(|c| c.instances),
                parts_posed_median: column(|c| c.parts_posed),
                layers_sampled_median: column(|c| c.layers_sampled),
                ik_chains_solved_median: column(|c| c.ik_chains_solved),
                ik_ground_casts_median: column(|c| c.ik_ground_casts),
            }
        });
        SimSections {
            skin,
            extract,
            assembly,
            checkpoints: None,
        }
    }
}

impl ExtractObserver for ExtractClock {
    // Sanctioned wall-clock site (see the module docs).
    #[allow(clippy::disallowed_methods)]
    fn begin(&mut self, phase: ExtractPhase) {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).open = Some((phase, Instant::now()));
    }

    // Sanctioned wall-clock site (see the module docs).
    #[allow(clippy::disallowed_methods)]
    fn end(&mut self, phase: ExtractPhase) {
        let mut samples = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((open, start)) = samples.open.take()
            && open == phase
        {
            let index = ExtractPhase::ALL
                .iter()
                .position(|p| *p == phase)
                .unwrap_or(0);
            samples.row[index] += start.elapsed();
        }
    }

    fn skin(&mut self, counts: SkinCounts) {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .counts
            .push(counts);
    }

    fn assembly(&mut self, counts: AssemblyCounts) {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .assembly
            .push(counts);
    }
}

/// Per-system samples keyed by name, in first-appearance order: a schedule rebuilt mid-run (a switch
/// that adds `path_follow` or physics) cannot shift one system's samples onto another. A schedule
/// refuses a duplicate system name (`L4018`), so a name appears at most once per frame.
#[derive(Default)]
pub(crate) struct SystemColumns {
    pub(crate) names: Vec<&'static str>,
    /// `(key, duration)` samples, one list per name, keys ascending.
    pub(crate) samples: Vec<Vec<(u64, Duration)>>,
}

impl SystemColumns {
    /// The dense matrix over `keys` (ascending): one row per name, `0.0` where that system did not
    /// run at a key. A system's own column holds only the keys it ran at, so medians and tails read
    /// that column; the raw [`ProfileSamples`] matrix is dense (a perfetto reader treats a missing
    /// entry the same way).
    pub(crate) fn dense_ms(&self, keys: &[u64]) -> Vec<Vec<f64>> {
        self.samples
            .iter()
            .map(|column| {
                keys.iter()
                    .map(|key| {
                        column
                            .binary_search_by_key(key, |(k, _)| *k)
                            .map_or(0.0, |at| duration_ms(column[at].1))
                    })
                    .collect()
            })
            .collect()
    }

    pub(crate) fn push(&mut self, frame: u64, observed: &[(&'static str, Duration)]) {
        for (name, duration) in observed {
            let column = match self.names.iter().position(|known| known == name) {
                Some(column) => column,
                None => {
                    self.names.push(name);
                    self.samples.push(Vec::new());
                    self.names.len() - 1
                }
            };
            self.samples[column].push((frame, *duration));
        }
    }
}

/// Reduces the measured columns to the report: medians and tails per system, per sequential cost and
/// for the frame total, plus the raw columns as [`ProfileSamples`]. Shared by every offline driver
/// (`profile_sim`, `profile_replay`), so a scene profile and a replay profile report the same
/// statistics.
fn reduce_sim(
    systems: SystemColumns,
    mut per_sequential: [Vec<Duration>; SEQUENTIAL_NAMES.len()],
    mut frame_totals: Vec<Duration>,
    frame_indices: Vec<u64>,
) -> (SimProfile, ProfileSamples) {
    let system_ms = systems.dense_ms(&frame_indices);
    let SystemColumns {
        names,
        samples: columns,
    } = systems;
    // Captured in measured order before the median passes below sort each column in place
    // (`median_ms` sorts its slice) — the raw columns need frame order, the medians don't.
    let sequential_ms: Vec<Vec<f64>> = per_sequential
        .iter()
        .map(|column| column.iter().map(|d| duration_ms(*d)).collect())
        .collect();
    let frame_total_ms: Vec<f64> = frame_totals.iter().map(|d| duration_ms(*d)).collect();

    let systems = names
        .iter()
        .zip(columns)
        .map(|(name, column)| {
            let (own_frames, mut own_ms): (Vec<u64>, Vec<f64>) = column
                .into_iter()
                .map(|(frame, duration)| (frame, duration_ms(duration)))
                .unzip();
            let own_tail = tail(&own_ms, &own_frames);
            SystemTiming {
                name: (*name).to_string(),
                median_ms: median_f64(&mut own_ms),
                tail: own_tail,
            }
        })
        .collect();

    let sequential = SEQUENTIAL_NAMES
        .iter()
        .zip(&mut per_sequential)
        .zip(&sequential_ms)
        .map(|((name, samples), column)| SystemTiming {
            name: (*name).to_string(),
            median_ms: median_ms(samples),
            tail: tail(column, &frame_indices),
        })
        .collect();

    let sim = SimProfile {
        systems,
        sequential,
        frame_total_median_ms: median_ms(&mut frame_totals),
        frame_total_tail: tail(&frame_total_ms, &frame_indices),
        // Read here rather than passed in: this driver just ran the schedule on whatever the
        // process resolved, and that is the count these medians describe.
        threads: Some(ludion_core::par::threads()),
    };

    let measured = frame_indices.len();
    let samples = ProfileSamples {
        frames: frame_indices,
        system_names: names.iter().map(|name| (*name).to_string()).collect(),
        system_ms,
        frame_total_ms,
        // `ProfileSamples::extract_ms`/`submit_ms` are the *live* tick's own spans
        // (`LIVE_SEQUENTIAL_NAMES` in `perf_live`, filed per rendered frame). The offline driver has
        // no such spans — its own `extract` measurement lives in `sim.sequential` above, taken beside
        // the tick rather than per rendered frame — so both columns are absent for every frame.
        extract_ms: vec![None; measured],
        submit_ms: vec![None; measured],
        // The offline GPU path (`profile_gpu` below) only ever produces one median per pass, not a
        // per-frame breakdown, so there is no per-frame column to report here.
        pass_names: Vec::new(),
        pass_ms: Vec::new(),
    };

    (sim, samples)
}

/// Profiles a recorded `.lrp` replay tick by tick through the game's own builder, returning the
/// report for the frames `from..=to` (`to` defaults to the replay's last frame).
///
/// The replay drives through the same loop [`replay_with`](crate::replay_with) uses, so the sim it
/// times is bit-identical to an unprofiled replay's (a test asserts the final `WorldHash`). Ticks
/// that produce a frame before `from` run unmeasured and count as [`ProfileReport::warmup_frames`];
/// frame 0 is the post-load world, so `from` 0 and 1 measure the same. Every sample, and every
/// [`TimingTail::max_frame`], is the produced-frame index (`engine.frame()` after the tick).
///
/// The report is the sim half only: `gpu` is `available: false` and `cluster` is `None`. Its
/// per-system, sequential and frame-total entries carry [`TimingTail`]s beside the medians, and
/// `samples` is the per-frame series. `label` names the replay in [`ProfileReport::scene`].
///
/// # Errors
/// `L3021` if the window falls outside the replay's recorded range or measures no frame, or if the
/// replay's `scene.load` (after a tick) or `engine.restore` resets the frame; and every error
/// [`replay_with`](crate::replay_with) can raise (a malformed `.lrp`, an unresolved scene, a
/// dispatch failure while driving).
///
/// # Example
/// ```
/// use ludion_engine::{drive_hashes, profile_replay, Engine};
/// use ludion_protocol::Command;
/// use ludion_protocol::command::SimStepParams;
///
/// // Record ten ticks of an inline scene into memory.
/// let sink = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
/// struct Sink(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);
/// impl std::io::Write for Sink {
///     fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
///         self.0.lock().unwrap().extend_from_slice(buf);
///         Ok(buf.len())
///     }
///     fn flush(&mut self) -> std::io::Result<()> { Ok(()) }
/// }
/// let mut live = Engine::new();
/// live.load_inline_scene("format: 1\nseed: 1\nentities: []\n").unwrap();
/// live.set_recording(Sink(sink.clone())).unwrap();
/// drive_hashes(&mut live, vec![Command::SimStep(SimStepParams { ticks: 10, hash: false })]).unwrap();
/// live.stop_recording().unwrap();
/// let bytes = sink.lock().unwrap().clone();
///
/// // Profile frames 3..=7 of it.
/// let report = profile_replay(Engine::builder(), &bytes, ".", 3, Some(7), "run.lrp".to_string())
///     .unwrap();
/// assert_eq!(report.measured_frames, 5);
/// let tail = report.sim.frame_total_tail.unwrap();
/// assert!((3..=7).contains(&tail.max_frame));
/// ```
pub fn profile_replay(
    builder: EngineBuilder,
    bytes: &[u8],
    project_root: impl AsRef<Path>,
    from: u64,
    to: Option<u64>,
    label: String,
) -> Result<ProfileReport, Diagnostic> {
    profile_replay_engine(builder, bytes, project_root, from, to, label).map(|(report, _)| report)
}

/// [`profile_replay`]'s core, also returning the driven engine so a test can compare its hash.
pub(crate) fn profile_replay_engine(
    builder: EngineBuilder,
    bytes: &[u8],
    project_root: impl AsRef<Path>,
    from: u64,
    to: Option<u64>,
    label: String,
) -> Result<(ProfileReport, Engine), Diagnostic> {
    let (mut engine, actions) = prepare_replay(builder, bytes, project_root, Keyframes::Skip)?;
    require_monotonic_frames("profile-replay", &actions)?;
    let to = resolve_window("profile-replay", from, to, total_frames(&actions)?)?;
    let mut hook = ReplayProfile {
        from,
        to,
        warmup: 0,
        observer: TimingObserver::default(),
        systems: SystemColumns::default(),
        per_sequential: Default::default(),
        frame_totals: Vec::new(),
        frame_indices: Vec::new(),
    };
    engine.set_checkpoint_timing(true);
    let driven = drive_actions_with(&mut engine, actions, &mut hook);
    let timed = engine.take_checkpoint_samples();
    engine.set_checkpoint_timing(false);
    driven?;
    let in_window: Vec<CheckpointSample> = timed
        .into_iter()
        .filter(|sample| in_produced_window(sample, from, to))
        .collect();

    if hook.frame_indices.is_empty() {
        return Err(Diagnostic::new(
            code::REPLAY_FRAME_WINDOW,
            format!(
                "profile-replay measured no frame in the window `--from {from} --to {to}`: frame 0 \
                 is the loaded world and no tick produces it"
            ),
        )
        .with_help(
            "widen the window to include at least one ticked frame (`--to 1` or later), or check \
             that the replay records a sim.step",
        ));
    }
    let measured = hook.frame_indices.len() as u64;
    let (sim, samples) = reduce_sim(
        hook.systems,
        hook.per_sequential,
        hook.frame_totals,
        hook.frame_indices,
    );
    let report = ProfileReport {
        scene: label,
        warmup_frames: hook.warmup,
        measured_frames: measured,
        quality: None,
        sim,
        gpu: GpuProfile {
            available: false,
            timestamps_supported: false,
            passes: Vec::new(),
            frame_median_ms: None,
            frame_tail: None,
        },
        transport: None,
        cluster: None,
        local_shadows: None,
        sun_cascades: None,
        decals: None,
        load: None,
        probes: None,
        culling: None,
        skin: None,
        extract: None,
        assembly: None,
        exposure: None,
        checkpoints: reduce_checkpoints(&in_window),
        whole_frame: None,
        samples: Some(samples),
    };
    Ok((report, engine))
}

/// Whether a checkpoint sample belongs to the replay window `[from, to]`, which counts *produced*
/// frames: a sample carries the tick's pre-advance frame, and the tick produces the next one.
fn in_produced_window(sample: &CheckpointSample, from: u64, to: u64) -> bool {
    (from..=to).contains(&(sample.frame.as_u64() + 1))
}

/// The [`DriveHook`] behind [`profile_replay`]: plain ticks outside the window, an observed and timed
/// tick inside it, and the end of the drive once the window is past.
struct ReplayProfile {
    from: u64,
    to: u64,
    warmup: u64,
    observer: TimingObserver,
    systems: SystemColumns,
    per_sequential: [Vec<Duration>; SEQUENTIAL_NAMES.len()],
    frame_totals: Vec<Duration>,
    frame_indices: Vec<u64>,
}

impl DriveHook for ReplayProfile {
    // Sanctioned wall-clock site: the frame-total `Instant::now` here measures observation only and
    // never feeds a tick (see the module docs).
    #[allow(clippy::disallowed_methods)]
    fn tick(&mut self, engine: &mut Engine) -> Result<bool, Diagnostic> {
        // The tick that *produces* frame N starts at frame N-1.
        let produced = engine.frame().as_u64() + 1;
        if produced < self.from {
            self.warmup += 1;
            return PlainDrive.tick(engine);
        }
        if produced > self.to {
            return Ok(false);
        }

        self.observer.reset();
        let start = Instant::now();
        engine.step_ticks_observed(1, &mut self.observer);
        let elapsed = start.elapsed();
        // What `sim.step` does after its ticks; whether this panic is the recorded reproduction is
        // decided by the drive loop.
        if let Some(panic) = engine.take_system_panic() {
            return Err(panic);
        }
        let frame = engine.frame().as_u64();
        self.frame_totals.push(elapsed);
        self.frame_indices.push(frame);

        for (samples, elapsed) in self
            .per_sequential
            .iter_mut()
            .zip(measure_sequential(engine))
        {
            samples.push(elapsed);
        }

        self.systems.push(frame, &self.observer.frame);
        Ok(true)
    }
}

/// A [`Duration`] in milliseconds, as an `f64` — the per-sample conversion the median helpers below
/// don't expose (they sort and reduce, they don't hand back the individual values).
fn duration_ms(duration: Duration) -> f64 {
    duration.as_secs_f64() * 1_000.0
}

/// The worst frame and nearest-rank 99th percentile of a per-frame column in frame order, `frames`
/// naming the frame each entry was measured at. `None` for an empty column. The maximum is the
/// first one when several tie.
pub(crate) fn tail(column_ms: &[f64], frames: &[u64]) -> Option<TimingTail> {
    let mut max_index = 0;
    for (i, ms) in column_ms.iter().enumerate() {
        if *ms > column_ms[max_index] {
            max_index = i;
        }
    }
    let max_ms = *column_ms.get(max_index)?;
    let mut sorted = column_ms.to_vec();
    sorted.sort_by(|a, b| a.total_cmp(b));
    let rank = (sorted.len() * 99).div_ceil(100);
    Some(TimingTail {
        max_ms,
        max_frame: frames.get(max_index).copied().unwrap_or_default(),
        p99_ms: sorted[rank - 1],
    })
}

/// Measures the clustered-forward light binning: the CPU build's median wall time over `frames`
/// builds, plus the occupancy of the tables the last one produced.
///
/// **No adapter is involved.** The binning is pure CPU arithmetic over the extracted scene
/// ([`ludion_renderer::cluster_stats`]), so this section is filled on a headless host exactly as it
/// is on a GPU one — the only part of a report that never degrades. It is also *why* the section can
/// exist at all without a profiler perturbing what it measures: the renderer's own per-frame
/// prologue is untouched, and an unprofiled frame pays exactly what it always paid.
///
/// The occupancy is taken from one build rather than reduced across `frames` of them because it is
/// not a measurement: the scene is fixed here (the same extracted scene is rebound each time, as in
/// [`profile_gpu`]), so every build produces byte-identical tables and a median over them would be a
/// more expensive spelling of any one.
// Sanctioned wall-clock site (see the module docs): this measures a pure function of an already
// extracted scene and never enters sim state.
#[allow(clippy::disallowed_methods)]
fn profile_cluster(
    engine: &mut Engine,
    frames: u64,
    warmup: u64,
) -> Result<ClusterProfile, Diagnostic> {
    let (width, height) = PROFILE_SIZE;
    // The *render* extent, not the output one: the tile half of the binning is a function of the
    // extent the scene is drawn at, which supersampling moves.
    let extent = engine.frame_size(width, height)?.render;
    let scene = engine
        .extract_render_scene(width, height)
        .map_err(collapse)?;

    for _ in 0..warmup {
        let _ = ludion_renderer::cluster_stats(&scene, extent);
    }

    let mut stats = ludion_renderer::cluster_stats(&scene, extent);
    let mut samples: Vec<f64> = Vec::new();
    for _ in 0..frames {
        let start = Instant::now();
        stats = ludion_renderer::cluster_stats(&scene, extent);
        samples.push(duration_ms(start.elapsed()));
    }

    Ok(ClusterProfile {
        build_median_ms: median_f64(&mut samples),
        lights: u64::from(stats.lights),
        cells: u64::from(stats.cells),
        occupied_cells: u64::from(stats.occupied_cells),
        total_refs: stats.total_refs,
        max_list_len: u64::from(stats.max_list_len),
        mean_list_len: stats.mean_list_len,
    })
}

/// Plans the frame's local-light shadows and reports what was requested, granted and skipped.
///
/// Like [`profile_cluster`] it needs no adapter: the planner is pure CPU arithmetic over the
/// extracted scene ([`ludion_renderer::local_shadow_stats`]), and the counts are deterministic, so
/// one call stands for every frame. It plans at the edge the frame itself would use — the quality's
/// atlas size, or 0 when the quality masks shadows — so a `low` report says it granted nothing.
fn profile_local_shadows(engine: &mut Engine) -> Result<LocalShadowProfile, Diagnostic> {
    let (width, height) = PROFILE_SIZE;
    let scene = engine
        .extract_render_scene(width, height)
        .map_err(collapse)?;
    let edge = engine.quality().local_shadow_edge();
    let stats = ludion_renderer::local_shadow_stats(&scene, edge);
    Ok(LocalShadowProfile {
        requested: u64::from(stats.requested),
        granted: u64::from(stats.granted),
        skipped: u64::from(stats.skipped),
        views: u64::from(stats.views),
        atlas_edge: u64::from(stats.atlas_edge),
    })
}

/// Counts the frame's decals by blend mode and the draws and receiver meshes the projector plans.
///
/// Like [`profile_local_shadows`] it needs no adapter: the packing is pure CPU over the extracted
/// scene ([`ludion_renderer::decal_stats`]). A scene without a decal has no panel.
fn profile_decals(engine: &mut Engine) -> Result<Option<DecalProfile>, Diagnostic> {
    let (width, height) = PROFILE_SIZE;
    let scene = engine
        .extract_render_scene(width, height)
        .map_err(collapse)?;
    if scene.decals.is_empty() {
        return Ok(None);
    }
    let stats = ludion_renderer::decal_stats(&scene);
    Ok(Some(DecalProfile {
        alpha: u64::from(stats.alpha),
        multiply: u64::from(stats.multiply),
        add: u64::from(stats.add),
        coat: u64::from(stats.coat),
        draws: u64::from(stats.draws),
        receiver_meshes: u64::from(stats.receiver_meshes),
    }))
}

/// Fits the frame's sun cascades and reports what the sun authored and the frame fitted.
///
/// Like [`profile_local_shadows`] it needs no adapter: the fit and the per-cascade cull are pure CPU
/// arithmetic over the extracted scene ([`ludion_renderer::sun_cascade_stats`]), and the numbers are
/// deterministic, so one call stands for every frame. It fits under the engine's own quality, so a
/// `low` report says it fitted nothing.
fn profile_sun_cascades(engine: &mut Engine) -> Result<SunCascadeProfile, Diagnostic> {
    let (width, height) = PROFILE_SIZE;
    let scene = engine
        .extract_render_scene(width, height)
        .map_err(collapse)?;
    let setting = engine.quality();
    let stats = ludion_renderer::sun_cascade_stats(&scene, &setting.quality, &setting.params);
    Ok(SunCascadeProfile {
        authored: u64::from(stats.authored),
        count: u64::from(stats.count),
        tile_edge: u64::from(stats.tile),
        cascades: stats
            .cascades
            .iter()
            .map(|c| SunCascadeSliceProfile {
                near: f64::from(c.near),
                far: f64::from(c.far),
                texel: f64::from(c.texel),
                casters: u64::from(c.casters),
            })
            .collect(),
    })
}

/// Collects GPU per-pass timings by rendering the extracted scene `warmup` + `frames` times and
/// taking the per-pass median. Returns `available: false` (never an error) when there is no adapter.
///
/// The cull's per-view counts ride the same renders through the renderer's readback ring: `None`
/// without an adapter, without a world mesh, or with culling off.
fn profile_gpu(
    engine: &mut Engine,
    frames: u64,
    warmup: u64,
) -> Result<(GpuProfile, Option<CullingProfile>, Option<ExposureProfile>), Diagnostic> {
    let (width, height) = PROFILE_SIZE;
    let size = engine.frame_size(width, height)?;
    let scene = engine
        .extract_render_scene(width, height)
        .map_err(collapse)?;
    let lod_radii = lod_radius_profiles(&ludion_renderer::lod_radii(&scene), |asset| {
        scene
            .mesh_assets
            .get(asset)
            .and_then(|mesh| engine.asset_cache().mesh_path(mesh))
            .map(str::to_string)
    });

    let renderer = match engine.renderer() {
        Ok(renderer) => renderer,
        // A headless host with no adapter is not a profiling failure — the sim section still stands.
        Err(diag) if diag.code == code::RENDER_NO_ADAPTER => {
            let gpu = GpuProfile {
                available: false,
                timestamps_supported: false,
                passes: Vec::new(),
                frame_median_ms: None,
                frame_tail: None,
            };
            return Ok((gpu, None, None));
        }
        Err(diag) => return Err(diag),
    };

    for _ in 0..warmup {
        let _ = renderer.dump_timings_json(&scene, size)?;
    }

    renderer.set_cull_stats(true);
    renderer.set_meter_readback(true);
    let mut meter_readings: Vec<MeterReading> = Vec::new();
    let mut cull_samples: Vec<Vec<CullViewCount>> = Vec::new();
    let mut timestamps_supported = true;
    let mut names: Vec<String> = Vec::new();
    let mut per_pass: Vec<Vec<f64>> = Vec::new();
    // The frame span of each measured render that had one, with its position among the renders.
    let mut spans: Vec<f64> = Vec::new();
    let mut span_positions: Vec<u64> = Vec::new();

    for position in 0..frames {
        let raw = parse_raw_timings(&renderer.dump_timings_json(&scene, size)?)?;
        cull_samples.extend(renderer.collect_cull_stats(false));
        meter_readings.extend(renderer.collect_meter_readings(false));
        timestamps_supported = raw.timestamps_supported;
        if let Some(span) = raw.frame_gpu_time_ms {
            spans.push(span);
            span_positions.push(position);
        }
        for pass in &raw.passes {
            let column = match names.iter().position(|known| *known == pass.name) {
                Some(column) => column,
                None => {
                    names.push(pass.name.clone());
                    per_pass.push(Vec::new());
                    names.len() - 1
                }
            };
            if let Some(ms) = pass.gpu_time_ms {
                per_pass[column].push(ms);
            }
        }
    }

    cull_samples.extend(renderer.collect_cull_stats(true));
    renderer.set_cull_stats(false);
    meter_readings.extend(renderer.collect_meter_readings(true));
    renderer.set_meter_readback(false);
    let exposure = reduce_exposure(&meter_readings);
    let mut culling = reduce_culling(&cull_samples, u64::from(renderer.cull_over_cap_views()));
    if let Some(culling) = &mut culling {
        culling.lod_radii = lod_radii;
    }

    let mut passes: Vec<PassTiming> = names
        .into_iter()
        .zip(per_pass)
        .map(|(name, samples)| pass_median(name, samples))
        .collect();
    // Each view is timed in its own one-shot render after the measured loop, so its renders never
    // reach the cull ring: `view:<name>` is its frame span, `view:<name>/<pass>` its passes.
    for (index, view) in scene.views.iter().enumerate() {
        let mut view_spans: Vec<f64> = Vec::new();
        let mut view_names: Vec<String> = Vec::new();
        let mut view_passes: Vec<Vec<f64>> = Vec::new();
        for _ in 0..frames {
            let raw = parse_raw_timings(&renderer.dump_view_timings_json(&scene, index)?)?;
            view_spans.extend(raw.frame_gpu_time_ms);
            for pass in &raw.passes {
                let column = match view_names.iter().position(|known| *known == pass.name) {
                    Some(column) => column,
                    None => {
                        view_names.push(pass.name.clone());
                        view_passes.push(Vec::new());
                        view_names.len() - 1
                    }
                };
                view_passes[column].extend(pass.gpu_time_ms);
            }
        }
        passes.push(pass_median(format!("view:{}", view.name), view_spans));
        passes.extend(
            view_names
                .into_iter()
                .zip(view_passes)
                .map(|(name, samples)| pass_median(format!("view:{}/{name}", view.name), samples)),
        );
    }

    let frame_tail = tail(&spans, &span_positions);
    let frame_median_ms = (!spans.is_empty()).then(|| median_f64(&mut spans));
    let gpu = GpuProfile {
        available: true,
        timestamps_supported,
        passes,
        frame_median_ms,
        frame_tail,
    };
    Ok((gpu, culling, exposure))
}

/// Measures the whole frame a game pays, `warmup` discarded then `frames` measured: tick, extract,
/// one render with reused resources, and a GPU wait, per frame. `None` (never an error) when there
/// is no adapter.
///
/// [`profile_engine_with`] calls it last when [`ProfileOptions::whole_frame`] is set, so its ticks
/// follow every other section's. What the two composites leave out is on [`WholeFrameProfile`].
///
/// The tick runs observed, split into its systems plus the time before, between and after them; the
/// observer costs two clock reads per system. Render is split into prepare, encode, queue submit
/// and wait from the ring's per-call segments; prepare further into its named phases by a
/// non-fencing [`FrameObserver`](ludion_renderer::FrameObserver), which changes nothing the frame
/// waits on. `timing` chooses which frames write pass timestamps ([`WholeFrameTiming`]); a timed
/// frame's timestamps are collected after its bracket, so its GPU span splits the wait, and it is
/// marked in [`WholeFrameProfile::timed`] and left out of the composites.
///
/// Under [`WholeFrameTiming::SpanAndCascades`], after the measured frames the loop runs
/// `CULL_TAIL_FRAMES` (8) more frames with the cull's counts armed to fill
/// [`WholeFrameProfile::cull_views`]; they are recorded in no column, but they tick the sim, so the
/// engine ends 8 ticks past the measured window.
///
/// # Errors
/// `L4007` if a system panics on one of its ticks, `L4023` if one does not run, `L1101`/`L2101`…
/// if the world cannot be extracted, `L2004`/`L2005` for a GPU device failure,
/// `L2011` if the device is lost while a frame is awaited, `L2013` if the GPU stops finishing work.
///
/// # Example
/// ```no_run
/// use ludion_engine::{profile_whole_frame, Engine, WholeFrameTiming};
///
/// let mut engine = Engine::new();
/// engine.load_inline_scene("format: 1\nentities: []\n").unwrap();
/// if let Some(whole) = profile_whole_frame(&mut engine, 60, 5, WholeFrameTiming::Off)? {
///     println!("serial median: {} ms", whole.serial.median_ms);
/// }
/// # Ok::<(), ludion_core::diagnostics::Diagnostic>(())
/// ```
pub fn profile_whole_frame(
    engine: &mut Engine,
    frames: u64,
    warmup: u64,
    timing: WholeFrameTiming,
) -> Result<Option<WholeFrameProfile>, Diagnostic> {
    let (width, height) = PROFILE_SIZE;
    let size = engine.frame_size(width, height)?;
    let mut ring = match engine.renderer() {
        Ok(renderer) => renderer.new_stream_readback(size)?,
        Err(diag) if diag.code == code::RENDER_NO_ADAPTER => return Ok(None),
        Err(diag) => return Err(diag),
    };
    ring.arm_segments();

    let measured = measure_whole_frame(engine, frames, warmup, timing, &mut ring);
    if let Ok(renderer) = engine.renderer() {
        renderer.set_split_sun_cascades(false);
    }
    let mut profile = measured?;
    if timing == WholeFrameTiming::SpanAndCascades {
        engine.renderer()?.set_cull_stats(true);
        let tail = run_cull_tail(engine, &mut ring);
        let renderer = engine.renderer()?;
        let samples = tail.map(|mut samples| {
            samples.extend(renderer.collect_cull_stats(true));
            samples
        });
        renderer.set_cull_stats(false);
        profile.cull_views = reduce_cull_views(&samples?);
    }
    Ok(Some(profile))
}

/// Which frames of [`profile_whole_frame`] write GPU pass timestamps.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WholeFrameTiming {
    /// No frame writes timestamps; every frame feeds the composites.
    Off,
    /// Every second frame (odd positions counted from the first measured frame) writes pass
    /// timestamps, for the GPU span, queue latency and per-pass columns.
    Span,
    /// [`Span`](Self::Span), plus the sun's cascaded shadow pass split into one pass per cascade
    /// tile on every second timed frame, and a cull tail after the measured frames that samples
    /// each view's caster counts.
    SpanAndCascades,
}

/// Frames the [`WholeFrameTiming::SpanAndCascades`] cull tail samples after the measured window.
const CULL_TAIL_FRAMES: u64 = 8;

/// Whether a frame scheduled for the cascade split actually split: a frame the timing ring skipped,
/// or a scene without cascades, files no sub-pass.
fn recorded_cascade_split(scheduled: bool, sub_passes: usize) -> bool {
    scheduled && sub_passes > 0
}

/// [`profile_whole_frame`]'s measured loop. It may leave the cascade split armed on an error; the
/// caller disarms it.
// Sanctioned wall-clock site (see the module docs): the clock brackets ticks, extracts and renders
// and never feeds a tick.
#[allow(clippy::disallowed_methods)]
fn measure_whole_frame(
    engine: &mut Engine,
    frames: u64,
    warmup: u64,
    timing: WholeFrameTiming,
    ring: &mut StreamReadback<ludion_core::time::FrameIndex>,
) -> Result<WholeFrameProfile, Diagnostic> {
    let (width, height) = PROFILE_SIZE;
    let size = engine.frame_size(width, height)?;
    let mut frame_indices: Vec<u64> = Vec::new();
    let mut tick_ms: Vec<f64> = Vec::new();
    let mut extract_ms: Vec<f64> = Vec::new();
    let mut render_ms: Vec<f64> = Vec::new();
    let mut split = FrameSplit::default();
    let mut observer = TimingObserver::default();
    let mut clock = PrepareClock::default();
    let mut timing_ring = engine.renderer()?.new_pass_timing_ring();
    for position in 0..warmup + frames {
        observer.reset();
        clock.reset();
        let tick_start = Instant::now();
        let ran = engine.advance_live_observed(&mut observer);
        let tick_end = Instant::now();
        let tick = tick_end - tick_start;
        require_tick(engine, ran)?;
        let frame = engine.frame();
        let start = Instant::now();
        let scene = engine
            .extract_render_scene(width, height)
            .map_err(collapse)?;
        let extract = start.elapsed();
        let renderer = engine.renderer()?;
        // Every second frame, odd positions counted from the first measured one, writes timestamps;
        // under the cascade split, every second of those splits the sun's cascades.
        let timed = timing != WholeFrameTiming::Off && (position + warmup) % 2 == 1;
        let cascade_split =
            timing == WholeFrameTiming::SpanAndCascades && (position + warmup) % 4 == 3;
        renderer.set_split_sun_cascades(cascade_split);
        let start = Instant::now();
        renderer.render_frame(
            &scene,
            size,
            ring,
            frame,
            timed.then_some(&mut timing_ring),
            FrameSinks {
                readback: false,
                present: None,
            },
            Some(&mut clock),
        )?;
        let mid = Instant::now();
        renderer.set_split_sun_cascades(false);
        renderer.wait_idle()?;
        let end = Instant::now();
        let render = end - start;
        if timed {
            // Outside every timed span: resolve and map the sample, then drain what is ready.
            // Samples arrive late by design, so each is filed by its stamp.
            let mut sample = renderer.collect_pass_timings(&mut timing_ring);
            renderer.wait_idle()?;
            loop {
                if let Some((stamp, timing)) = sample {
                    if let Some(span) = timing.frame_gpu_time_ms {
                        split.render_gpu_span.insert(stamp.as_u64(), span);
                    }
                    let passes = timing
                        .passes
                        .into_iter()
                        .map(|pass| (pass.name, pass.gpu_time_ms))
                        .collect();
                    split.render_passes.insert(stamp.as_u64(), passes);
                }
                sample = renderer.collect_pass_timings(&mut timing_ring);
                if sample.is_none() {
                    break;
                }
            }
        }
        if position >= warmup {
            frame_indices.push(frame.as_u64());
            tick_ms.push(duration_ms(tick));
            extract_ms.push(duration_ms(extract));
            render_ms.push(duration_ms(render));
            split.push(frame.as_u64(), &observer, tick_start, tick_end);
            split.push_render(mid - start, end - mid, ring.last_segments());
            split.push_prepare(&clock);
            split.sub_passes.push(
                ring.last_sub_passes()
                    .iter()
                    .map(|sub| (sub.name.clone(), sub.record_ms))
                    .collect(),
            );
            split.timed.push(timed);
            split.cascade_split.push(recorded_cascade_split(
                cascade_split,
                ring.last_sub_passes().len(),
            ));
        }
    }
    Ok(reduce_whole_frame(
        frame_indices,
        tick_ms,
        extract_ms,
        render_ms,
        split,
    ))
}

/// The [`WholeFrameTiming::SpanAndCascades`] cull tail: [`CULL_TAIL_FRAMES`] frames through the
/// measured loop's tick, extract, render and wait, untimed, unsplit and recorded in no column. Each
/// frame drains the finished cull samples so the three-deep ring never skips one; returns them.
fn run_cull_tail(
    engine: &mut Engine,
    ring: &mut StreamReadback<ludion_core::time::FrameIndex>,
) -> Result<Vec<Vec<CullViewCount>>, Diagnostic> {
    let (width, height) = PROFILE_SIZE;
    let size = engine.frame_size(width, height)?;
    let mut observer = TimingObserver::default();
    let mut samples = Vec::new();
    for _ in 0..CULL_TAIL_FRAMES {
        observer.reset();
        let ran = engine.advance_live_observed(&mut observer);
        require_tick(engine, ran)?;
        let frame = engine.frame();
        let scene = engine
            .extract_render_scene(width, height)
            .map_err(collapse)?;
        let renderer = engine.renderer()?;
        renderer.render_frame(
            &scene,
            size,
            ring,
            frame,
            None,
            FrameSinks {
                readback: false,
                present: None,
            },
            None,
        )?;
        renderer.wait_idle()?;
        samples.extend(renderer.collect_cull_stats(false));
    }
    Ok(samples)
}

/// Per cull view, in first-seen order, the medians of the cull tail's samples.
fn reduce_cull_views(samples: &[Vec<CullViewCount>]) -> Vec<WholeFrameCullView> {
    // Per view: instances, drawn, skinned drawn.
    type Column<'a> = (&'a str, Vec<f64>, Vec<f64>, Vec<f64>);
    let mut columns: Vec<Column> = Vec::new();
    for view in samples.iter().flatten() {
        let column = match columns.iter().position(|(name, ..)| *name == view.name) {
            Some(column) => column,
            None => {
                columns.push((&view.name, Vec::new(), Vec::new(), Vec::new()));
                columns.len() - 1
            }
        };
        columns[column].1.push(f64::from(view.instances));
        columns[column].2.push(f64::from(view.drawn));
        columns[column].3.push(f64::from(view.skinned_drawn));
    }
    columns
        .into_iter()
        .map(
            |(name, mut instances, mut drawn, mut skinned)| WholeFrameCullView {
                name: name.to_string(),
                sampled_frames: instances.len() as u64,
                instances_median: median_f64(&mut instances),
                drawn_median: median_f64(&mut drawn),
                skinned_drawn_median: median_f64(&mut skinned),
            },
        )
        .collect()
}

/// One timed frame's passes: name and GPU time, `None` where the pass wrote none.
type FramePasses = Vec<(String, Option<f64>)>;

/// The whole frame's split columns: the tick's per-system times and the remainder around them, and
/// the render's parts.
#[derive(Default)]
struct FrameSplit {
    systems: SystemColumns,
    before_ms: Vec<f64>,
    between_ms: Vec<f64>,
    after_ms: Vec<f64>,
    render_prepare_ms: Vec<f64>,
    render_encode_ms: Vec<f64>,
    render_queue_submit_ms: Vec<f64>,
    render_wait_ms: Vec<f64>,
    /// One row per [`FramePhase::ALL`](ludion_renderer::FramePhase::ALL) phase, one entry per frame.
    prepare_phase_ms: [Vec<f64>; ludion_renderer::FramePhase::ALL.len()],
    /// Each timed frame's GPU span, by frame stamp.
    render_gpu_span: BTreeMap<u64, f64>,
    /// Each timed frame's per-pass GPU times, by frame stamp.
    render_passes: BTreeMap<u64, FramePasses>,
    /// Per frame: each split sub-pass's CPU record time, empty on a frame that split nothing.
    sub_passes: Vec<Vec<(String, f64)>>,
    /// Per frame: whether it wrote pass timestamps.
    timed: Vec<bool>,
    /// Per frame: whether it split the sun's cascades.
    cascade_split: Vec<bool>,
}

impl FrameSplit {
    /// Files one render's prepare phases from `clock`.
    fn push_prepare(&mut self, clock: &PrepareClock) {
        for (row, phase) in self.prepare_phase_ms.iter_mut().zip(clock.phases) {
            row.push(duration_ms(phase));
        }
    }

    /// Files one observed tick spanning `start..end`. A name run twice in one tick is summed, so the
    /// systems plus the remainder equal the tick exactly.
    fn push(&mut self, frame: u64, observer: &TimingObserver, start: Instant, end: Instant) {
        let mut folded: Vec<(&'static str, Duration)> = Vec::new();
        for &(name, duration) in &observer.frame {
            match folded.iter_mut().find(|(known, _)| *known == name) {
                Some((_, total)) => *total += duration,
                None => folded.push((name, duration)),
            }
        }
        self.systems.push(frame, &folded);
        let (before, between, after) = match (observer.first_before, observer.last_after) {
            (Some(first), Some(last)) => (first - start, observer.between, end - last),
            _ => (end - start, Duration::ZERO, Duration::ZERO),
        };
        self.before_ms.push(duration_ms(before));
        self.between_ms.push(duration_ms(between));
        self.after_ms.push(duration_ms(after));
    }

    /// Files one render: the `render_frame` call, the GPU wait after it, and the call's segments
    /// (all zero when the ring read none). Prepare is the call minus the graph's own total.
    fn push_render(&mut self, call: Duration, wait: Duration, segments: Option<FrameSegments>) {
        let segments = segments.unwrap_or_default();
        self.render_prepare_ms
            .push((duration_ms(call) - segments.total_ms).max(0.0));
        self.render_encode_ms
            .push(segments.allocate_ms + segments.record_ms);
        self.render_queue_submit_ms.push(segments.queue_submit_ms);
        self.render_wait_ms.push(duration_ms(wait));
    }
}

/// Builds a [`WholeFrameProfile`] from its columns, its composites reduced from the profile's own
/// [`serial_ms`](WholeFrameProfile::serial_ms) and [`overlapped_ms`](WholeFrameProfile::overlapped_ms).
fn reduce_whole_frame(
    frames: Vec<u64>,
    tick_ms: Vec<f64>,
    extract_ms: Vec<f64>,
    render_ms: Vec<f64>,
    split: FrameSplit,
) -> WholeFrameProfile {
    let empty = CompositeTiming {
        median_ms: 0.0,
        tail: TimingTail {
            max_ms: 0.0,
            max_frame: 0,
            p99_ms: 0.0,
        },
    };
    let system_ms = split.systems.dense_ms(&frames);
    let render_gpu_span_ms = frames
        .iter()
        .map(|frame| split.render_gpu_span.get(frame).copied())
        .collect();
    let frame_passes: Vec<Option<&FramePasses>> = frames
        .iter()
        .map(|frame| split.render_passes.get(frame))
        .collect();
    let render_pass_names = first_seen_names(
        frame_passes
            .iter()
            .flatten()
            .flat_map(|passes| passes.iter().map(|(name, _)| name)),
    );
    let render_pass_gpu_ms = render_pass_names
        .iter()
        .map(|name| {
            frame_passes
                .iter()
                .map(|passes| {
                    (*passes)?
                        .iter()
                        .find(|(known, _)| known == name)
                        .and_then(|(_, ms)| *ms)
                })
                .collect()
        })
        .collect();
    let render_sub_pass_names = first_seen_names(
        split
            .sub_passes
            .iter()
            .flat_map(|subs| subs.iter().map(|(name, _)| name)),
    );
    let render_sub_pass_ms = render_sub_pass_names
        .iter()
        .map(|name| {
            split
                .sub_passes
                .iter()
                .map(|subs| {
                    subs.iter()
                        .find(|(known, _)| known == name)
                        .map(|(_, ms)| *ms)
                })
                .collect()
        })
        .collect();
    let mut profile = WholeFrameProfile {
        frames,
        tick_ms,
        extract_ms,
        render_ms,
        system_names: split
            .systems
            .names
            .iter()
            .map(|name| (*name).to_string())
            .collect(),
        system_ms,
        before_systems_ms: split.before_ms,
        between_systems_ms: split.between_ms,
        after_systems_ms: split.after_ms,
        render_prepare_ms: split.render_prepare_ms,
        render_encode_ms: split.render_encode_ms,
        render_queue_submit_ms: split.render_queue_submit_ms,
        render_wait_ms: split.render_wait_ms,
        prepare_phase_names: ludion_renderer::FramePhase::ALL
            .iter()
            .map(|phase| phase.name().to_string())
            .collect(),
        prepare_phase_ms: split.prepare_phase_ms.into(),
        render_gpu_span_ms,
        timed: split.timed,
        cascade_split: split.cascade_split,
        render_pass_names,
        render_pass_gpu_ms,
        render_sub_pass_names,
        render_sub_pass_ms,
        cull_views: Vec::new(),
        serial: empty.clone(),
        overlapped: empty,
    };
    let composite = |mut column: Vec<f64>, frames: &[u64]| -> Option<CompositeTiming> {
        let tail = tail(&column, frames)?;
        Some(CompositeTiming {
            median_ms: median_f64(&mut column),
            tail,
        })
    };
    let untimed = profile.untimed_frames();
    if let Some(serial) = composite(profile.serial_ms(), &untimed) {
        profile.serial = serial;
    }
    if let Some(overlapped) = composite(profile.overlapped_ms(), &untimed) {
        profile.overlapped = overlapped;
    }
    profile
}

/// The distinct `names`, in first-seen order.
fn first_seen_names<'a>(names: impl Iterator<Item = &'a String>) -> Vec<String> {
    let mut seen: Vec<String> = Vec::new();
    for name in names {
        if !seen.contains(name) {
            seen.push(name.clone());
        }
    }
    seen
}

/// The `exposure` section over the metered readings of the measured renders: medians, and how many
/// readings sat on the authored range's end. `None` when nothing was metered (a manual-exposure
/// scene).
fn reduce_exposure(readings: &[MeterReading]) -> Option<ExposureProfile> {
    if readings.is_empty() {
        return None;
    }
    let mut correction: Vec<f64> = readings
        .iter()
        .map(|r| f64::from(r.correction_ev))
        .collect();
    let mut mean_log2: Vec<f64> = readings.iter().map(|r| f64::from(r.mean_log2)).collect();
    Some(ExposureProfile {
        sampled_frames: readings.len() as u64,
        correction_ev_median: median_f64(&mut correction),
        mean_log2_median: median_f64(&mut mean_log2),
        clamped_frames: readings.iter().filter(|r| r.clamped).count() as u64,
    })
}

/// A renderer timings payload, or `L2005` if it does not follow the schema.
fn parse_raw_timings(json: &str) -> Result<RawTimings, Diagnostic> {
    serde_json::from_str(json).map_err(|error| {
        Diagnostic::new(
            code::RENDER_READBACK_FAILED,
            format!("the renderer's GPU timings could not be parsed: {error}"),
        )
        .with_help("report this as a renderer bug: `dump_timings_json` must emit its schema")
    })
}

/// The median of `samples` as a pass row; `None` when the backend gave no sample.
fn pass_median(name: String, mut samples: Vec<f64>) -> PassTiming {
    PassTiming {
        name,
        median_ms: if samples.is_empty() {
            None
        } else {
            Some(median_f64(&mut samples))
        },
    }
}

/// One report entry per chained asset; `path` names an asset by its index, `mesh_assets[N]` when it
/// has no path.
fn lod_radius_profiles(
    radii: &[LodRadii],
    path: impl Fn(usize) -> Option<String>,
) -> Vec<LodRadiusProfile> {
    radii
        .iter()
        .map(|entry| {
            let mut sorted: Vec<f64> = entry.radii.iter().map(|&r| f64::from(r)).collect();
            let median = median_f64(&mut sorted);
            LodRadiusProfile {
                mesh: path(entry.asset).unwrap_or_else(|| format!("mesh_assets[{}]", entry.asset)),
                skinned: entry.skinned,
                instances: sorted.len() as u64,
                radius_min: sorted.first().copied().unwrap_or(0.0),
                radius_median: median,
                radius_max: sorted.last().copied().unwrap_or(0.0),
            }
        })
        .collect()
}

/// The per-view median of the sampled frames' cull counts, views in first-seen order; `None` when no
/// frame was sampled (culling off, or no world mesh).
fn reduce_culling(samples: &[Vec<CullViewCount>], over_cap_views: u64) -> Option<CullingProfile> {
    if samples.is_empty() {
        return None;
    }
    // Per view: instances, drawn, and one column per LOD level (empty without a chain).
    type Column<'a> = (&'a str, Vec<f64>, Vec<f64>, Vec<Vec<f64>>);
    let mut columns: Vec<Column> = Vec::new();
    for view in samples.iter().flatten() {
        let column = match columns.iter().position(|(name, ..)| *name == view.name) {
            Some(column) => column,
            None => {
                columns.push((&view.name, Vec::new(), Vec::new(), Vec::new()));
                columns.len() - 1
            }
        };
        columns[column].1.push(f64::from(view.instances));
        columns[column].2.push(f64::from(view.drawn));
        let levels = &mut columns[column].3;
        if levels.len() < view.levels_drawn.len() {
            levels.resize_with(view.levels_drawn.len(), Vec::new);
        }
        for (level, count) in view.levels_drawn.iter().enumerate() {
            levels[level].push(f64::from(*count));
        }
    }
    Some(CullingProfile {
        sampled_frames: samples.len() as u64,
        over_cap_views,
        lod_radii: Vec::new(),
        views: columns
            .into_iter()
            .map(
                |(name, mut instances, mut drawn, mut levels)| CullViewProfile {
                    name: name.to_string(),
                    instances_median: median_f64(&mut instances),
                    drawn_median: median_f64(&mut drawn),
                    levels_drawn_median: levels.iter_mut().map(|l| median_f64(l)).collect(),
                },
            )
            .collect(),
    })
}

/// The `dump_timings_json` shape, parsed back to lift per-pass numbers out (reusing the renderer's
/// one timings machinery rather than duplicating the timestamp path).
#[derive(serde::Deserialize)]
struct RawTimings {
    timestamps_supported: bool,
    passes: Vec<RawPass>,
    #[serde(default)]
    frame_gpu_time_ms: Option<f64>,
}

#[derive(serde::Deserialize)]
struct RawPass {
    name: String,
    gpu_time_ms: Option<f64>,
}

/// Median of a duration sample set, in milliseconds (`0.0` for an empty set). Sorts in place.
fn median_ms(samples: &mut [Duration]) -> f64 {
    if samples.is_empty() {
        return 0.0;
    }
    samples.sort_unstable();
    let mid = samples.len() / 2;
    let ms = |d: Duration| d.as_secs_f64() * 1_000.0;
    if samples.len() % 2 == 1 {
        ms(samples[mid])
    } else {
        (ms(samples[mid - 1]) + ms(samples[mid])) / 2.0
    }
}

/// Median of an `f64` sample set (`0.0` for an empty set). Sorts in place.
///
/// Shared with the live profiler ([`perf_live`](crate::perf_live)): one median statistic, so an
/// offline report and a live window are comparable numbers.
pub(crate) fn median_f64(samples: &mut [f64]) -> f64 {
    if samples.is_empty() {
        return 0.0;
    }
    samples.sort_by(|a, b| a.total_cmp(b));
    let mid = samples.len() / 2;
    if samples.len() % 2 == 1 {
        samples[mid]
    } else {
        (samples[mid - 1] + samples[mid]) / 2.0
    }
}

/// A profile budget: millisecond ceilings for the frame total, the cluster build, the sim-thread
/// extract cost, individual systems, GPU passes, and post-process effect groups. Every section is
/// optional — a budget checks only the lines it names. Parsed from a host's
/// `--check`/`--profile-check` TOML file by [`load_budget`]; compared against a report by
/// [`check_budget`].
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Budget {
    /// The sim worker count the ceilings were calibrated at; a report measured at another count is
    /// refused by the facade's check (`L4020`). [`check_budget`] does not read it.
    #[serde(default)]
    pub threads: Option<usize>,
    /// The quality preset the ceilings were calibrated at, `full` when absent; a report measured at
    /// another is refused by the facade's check (`L4020`). [`check_budget`] does not read it.
    #[serde(default)]
    pub quality: Option<String>,
    /// Ceiling on the median sim-frame total, in milliseconds.
    #[serde(default)]
    pub frame_total_ms: Option<f64>,
    /// Ceiling on the sum of every post-process group's member passes, in milliseconds — the whole
    /// post chain as one number, whichever of its alternative sub-chains this scene ran.
    #[serde(default)]
    pub post_total_ms: Option<f64>,
    /// Ceiling on the median clustered-forward cluster build, in milliseconds — the CPU cost of
    /// deciding which lights each cell's list holds. A scalar rather than a table because there is
    /// one build per frame; skipped (never failed) when the report carries no cluster section, which
    /// is every live capture.
    #[serde(default)]
    pub cluster_build_ms: Option<f64>,
    /// Ceiling on the median of the report's `extract` sequential timing — the sim thread's
    /// per-frame extract cost, the one budget line on CPU work that scales with *visual* population
    /// (particles are evaluated there). Checked against [`SimProfile::sequential`]'s `extract` entry,
    /// which both the offline driver (`SEQUENTIAL_NAMES`) and a live capture (`LIVE_SEQUENTIAL_NAMES`)
    /// carry, so this line is checkable on either host; skipped (never failed) when no `extract`
    /// entry exists at all.
    #[serde(default)]
    pub extract_ms: Option<f64>,
    /// Ceiling on the report's `load.total_ms` — one run's wall time from the first load phase to the
    /// end of the first frame, renderer creation included. A single sample, not a median. A report
    /// with no `load` section (a live capture, `--profile-replay`, an unobserved host) is `L4025`.
    #[serde(default)]
    pub load_total_ms: Option<f64>,
    /// Ceiling on the worst single sim frame, in milliseconds — what a median hides. Checked
    /// against the frame total's [`TimingTail::max_ms`]; skipped (never failed) when the report
    /// carries no tail, which is every live capture.
    #[serde(default)]
    pub frame_total_max_ms: Option<f64>,
    /// Ceiling on the median frame-spanning GPU time, in milliseconds — first timed pass start to
    /// last timed pass end, the number to read for frame cost (see `GpuProfile::frame_median_ms`).
    /// A report that measured no span (no adapter, no timestamps, or a backend that cannot prove one
    /// queue timeline) is `L4019`, never a pass.
    #[serde(default)]
    pub gpu_frame_ms: Option<f64>,
    /// Ceiling on the worst frame-spanning GPU time, in milliseconds. Checked against the span's
    /// `GpuProfile::frame_tail`, which a live capture carries too; a report without one is `L4019`.
    #[serde(default)]
    pub gpu_frame_max_ms: Option<f64>,
    /// Ceiling on the whole frame's serial p99, in milliseconds: tick + extract + render with a GPU
    /// wait, per frame (see [`WholeFrameProfile`]). The overlapped composite is never gated. A
    /// report with no `whole_frame` section (a live capture, `--profile-replay`, no adapter) is
    /// `L4036`.
    #[serde(default)]
    pub whole_frame_p99_ms: Option<f64>,
    /// Per-system median ceilings, keyed by system name.
    #[serde(default)]
    pub systems: BTreeMap<String, f64>,
    /// Per-system worst-frame ceilings, keyed by system name; same skip rule as
    /// `frame_total_max_ms`. A failure names the frame the worst sample occurred at.
    #[serde(default)]
    pub systems_max: BTreeMap<String, f64>,
    /// Per-GPU-pass median ceilings, keyed by pass name.
    #[serde(default)]
    pub passes: BTreeMap<String, f64>,
    /// Per-effect-group ceilings, keyed by post-process group name (a fixed set, listed by
    /// `ludion explain L4006`). A group's measured value is the sum of its member passes' medians,
    /// so one entry budgets a whole effect however many passes its implementation spends — a mip
    /// pyramid is one number, not twelve.
    #[serde(default)]
    pub post_groups: BTreeMap<String, f64>,
    /// Per-secondary-view ceilings on the median GPU frame span, keyed by `RenderView` name: the
    /// report's `view:<name>` row. Offline reports only; a live capture carries no view rows.
    #[serde(default)]
    pub views: BTreeMap<String, f64>,
}

/// Reads and parses a budget file. Any read error, malformed TOML or `quality` that names no preset
/// is an `L4004`.
///
/// # Errors
/// One `L4004` [`Diagnostic`] when the file cannot be read or is not a valid budget.
pub fn load_budget(path: &Path) -> Result<Budget, Diagnostic> {
    let text = std::fs::read_to_string(path)
        .map_err(|error| budget_invalid(path, format!("could not read the file: {error}")))?;
    let budget: Budget =
        toml::from_str(&text).map_err(|error| budget_invalid(path, error.to_string()))?;
    let presets = ludion_renderer::Quality::PRESET_NAMES;
    if let Some(quality) = &budget.quality
        && !presets.contains(&quality.as_str())
    {
        return Err(budget_invalid(
            path,
            format!(
                "`quality = \"{quality}\"` names no preset; use one of {}",
                presets.join(", ")
            ),
        ));
    }
    Ok(budget)
}

/// The frame graph's fixed pass names — the full universe
/// [`build_frame_graph`](ludion_renderer::build_frame_graph) can ever produce (`shadow` only for a
/// scene with a sun, `overlay` only for a scene with UI, `resolve` only above a render scale of 1, `upscale` only below it,
/// `gi_inject` only for a scene with a bouncing `GiVolume` and a light marked dynamic,
/// `probe_relight` only for a scene with probes, `local_shadow` (and `local_shadow_debug`) only for a scene with a shadowed spot or
/// point light, `drop_shadow_occlusion` only for a scene with a drop shadow, `projector` for a drop
/// shadow or a `multiply`/`add` decal, `decals_lit` only for an `alpha` or `coat` decal, `decal_receivers`
/// only for a decal that lists receiver meshes, `transparent_depth` only for a scene with a
/// sprite, particle or world text under fog or depth of field, `cull` only for a scene with a world
/// mesh and culling on, `rain_occlusion` only for a scene with a `Rain`, `lens_down_1..5` and `lens_up_0..4` only for a scene with anamorphic streaks, `cloud_march` only for slab clouds,
/// `velocity`, `velocity_rows`, `velocity_tiles`, `velocity_neighbours` and `motion_blur` only for a scene that blurs movement).
/// Static and scene-independent, unlike
/// [`SimProfile::systems`]: a report's own `gpu.passes` list is *not* the producible set, because a
/// missing adapter or a UI-free scene leaves it incomplete without that being a budget-key mistake.
const KNOWN_PASS_NAMES: [&str; 77] = [
    ludion_renderer::graph::pass::CULL,
    ludion_renderer::graph::pass::SHADOW,
    ludion_renderer::graph::pass::LOCAL_SHADOW,
    ludion_renderer::graph::pass::RAIN_OCCLUSION,
    ludion_renderer::graph::pass::PREPASS,
    ludion_renderer::graph::pass::SSAO,
    ludion_renderer::graph::pass::SSAO_BLUR,
    ludion_renderer::graph::pass::GI_INJECT,
    ludion_renderer::graph::pass::SCENE,
    ludion_renderer::graph::pass::REFLECTIONS,
    ludion_renderer::graph::pass::TRANSPARENTS,
    ludion_renderer::graph::pass::TRANSPARENT_DEPTH,
    ludion_renderer::graph::pass::VELOCITY,
    ludion_renderer::graph::pass::VELOCITY_ROWS,
    ludion_renderer::graph::pass::VELOCITY_TILES,
    ludion_renderer::graph::pass::VELOCITY_NEIGHBOURS,
    ludion_renderer::graph::pass::MOTION_BLUR,
    ludion_renderer::graph::pass::HIZ_SEED,
    ludion_renderer::graph::pass::HIZ_REDUCE,
    ludion_renderer::graph::pass::SSR_COLOR_SEED,
    ludion_renderer::graph::pass::SSR_COLOR_REDUCE,
    ludion_renderer::graph::pass::SSR_TRACE,
    ludion_renderer::graph::pass::SSR_BLEND,
    ludion_renderer::graph::pass::SSR_DEBUG,
    ludion_renderer::graph::pass::DROP_SHADOW_OCCLUSION,
    ludion_renderer::graph::pass::DECAL_RECEIVERS,
    ludion_renderer::graph::pass::DECALS_LIT,
    ludion_renderer::graph::pass::PROJECTOR,
    ludion_renderer::graph::pass::PROBE_DEBUG,
    ludion_renderer::graph::pass::LOCAL_SHADOW_DEBUG,
    ludion_renderer::graph::pass::IRRADIANCE_DEBUG,
    ludion_renderer::graph::pass::EXPOSURE_METER_DEBUG,
    ludion_renderer::graph::pass::PROBE_RELIGHT,
    ludion_renderer::graph::pass::SHAFTS,
    ludion_renderer::graph::pass::SHAFTS_BLUR,
    ludion_renderer::graph::pass::MEDIUM_SCATTER,
    ludion_renderer::graph::pass::MEDIUM_SCATTER_BLUR,
    ludion_renderer::graph::pass::DOF_COC,
    ludion_renderer::graph::pass::DOF,
    ludion_renderer::graph::pass::BLOOM_THRESHOLD,
    ludion_renderer::graph::pass::EXPOSURE_METER,
    ludion_renderer::graph::pass::BLOOM_DOWN[0],
    ludion_renderer::graph::pass::BLOOM_DOWN[1],
    ludion_renderer::graph::pass::BLOOM_DOWN[2],
    ludion_renderer::graph::pass::BLOOM_DOWN[3],
    ludion_renderer::graph::pass::BLOOM_DOWN[4],
    ludion_renderer::graph::pass::BLOOM_UP[0],
    ludion_renderer::graph::pass::BLOOM_UP[1],
    ludion_renderer::graph::pass::BLOOM_UP[2],
    ludion_renderer::graph::pass::BLOOM_UP[3],
    ludion_renderer::graph::pass::BLOOM_UP[4],
    ludion_renderer::graph::pass::LENS_DOWN[0],
    ludion_renderer::graph::pass::LENS_DOWN[1],
    ludion_renderer::graph::pass::LENS_DOWN[2],
    ludion_renderer::graph::pass::LENS_DOWN[3],
    ludion_renderer::graph::pass::LENS_DOWN[4],
    ludion_renderer::graph::pass::LENS_UP[0],
    ludion_renderer::graph::pass::LENS_UP[1],
    ludion_renderer::graph::pass::LENS_UP[2],
    ludion_renderer::graph::pass::LENS_UP[3],
    ludion_renderer::graph::pass::LENS_UP[4],
    ludion_renderer::graph::pass::CLOUD_MARCH,
    ludion_renderer::graph::pass::COMPOSITE,
    ludion_renderer::graph::pass::PAINT_DOWN,
    ludion_renderer::graph::pass::PAINT_TENSOR,
    ludion_renderer::graph::pass::PAINT_FILTER,
    ludion_renderer::graph::pass::PAINT_BLEND,
    ludion_renderer::graph::pass::SMAA_EDGES,
    ludion_renderer::graph::pass::SMAA_WEIGHTS,
    ludion_renderer::graph::pass::SMAA_BLEND,
    ludion_renderer::graph::pass::RESOLVE,
    ludion_renderer::graph::pass::UPSCALE,
    ludion_renderer::graph::pass::OVERLAY,
    ludion_renderer::graph::pass::SCREEN_FX[0],
    ludion_renderer::graph::pass::SCREEN_FX[1],
    ludion_renderer::graph::pass::SCREEN_FX[2],
    ludion_renderer::graph::pass::SCREEN_FX[3],
];

/// The post-process effect groups a budget can put a ceiling on, and the passes each one sums.
///
/// A group exists so a budget can name an *effect* rather than an implementation: `bloom` is eleven
/// passes today and was three before the pyramid replaced the single blur, and a budget that had to
/// enumerate them would have to be rewritten every time the chain's shape changed.
///
/// Members reference the [`pass`](ludion_renderer::graph::pass) constants (never string literals),
/// exactly as [`KNOWN_PASS_NAMES`] does, so a pass rename cannot silently empty a group.
/// Only groups whose passes exist are listed — an effect with no passes yet gets its group when it
/// gets its passes.
///
/// **There is deliberately no `composite` group.** Composite is one pass, and folding is what
/// guarantees it stays one pass however many effects it grows: a group beside `[passes] composite`
/// would be a second way to budget the same number. By the same rule there is no `prepass` group: the
/// prepass is one pass, it exists for exactly one reason, and turning ambient occlusion on is what
/// schedules it — so it is a *member of* `ssao`, which is the effect a budget wants to name. If a
/// second consumer of the prepass ever arrives (depth/normal outlines are the recorded candidate), it
/// stops being SSAO's cost alone and earns its own line.
///
/// `lens` is the anamorphic streak chain's ten passes, present only when `PostProcess.anamorphic` is
/// above zero.
///
/// `exposure` is the one `exposure_meter` compute pass, present only for `exposure_mode: metered`.
///
/// `ssr` is the pyramids and the trace, not `reflections` (which runs every frame for the sky) and not
/// the `ssr_debug` view.
const POST_GROUPS: [(&str, &[&str]); 10] = [
    (
        "bloom",
        &[
            ludion_renderer::graph::pass::BLOOM_THRESHOLD,
            ludion_renderer::graph::pass::BLOOM_DOWN[0],
            ludion_renderer::graph::pass::BLOOM_DOWN[1],
            ludion_renderer::graph::pass::BLOOM_DOWN[2],
            ludion_renderer::graph::pass::BLOOM_DOWN[3],
            ludion_renderer::graph::pass::BLOOM_DOWN[4],
            ludion_renderer::graph::pass::BLOOM_UP[0],
            ludion_renderer::graph::pass::BLOOM_UP[1],
            ludion_renderer::graph::pass::BLOOM_UP[2],
            ludion_renderer::graph::pass::BLOOM_UP[3],
            ludion_renderer::graph::pass::BLOOM_UP[4],
        ],
    ),
    (
        "ssao",
        &[
            ludion_renderer::graph::pass::PREPASS,
            ludion_renderer::graph::pass::SSAO,
            ludion_renderer::graph::pass::SSAO_BLUR,
        ],
    ),
    (
        "shafts",
        &[
            ludion_renderer::graph::pass::SHAFTS,
            ludion_renderer::graph::pass::SHAFTS_BLUR,
        ],
    ),
    (
        "medium_scatter",
        &[
            ludion_renderer::graph::pass::MEDIUM_SCATTER,
            ludion_renderer::graph::pass::MEDIUM_SCATTER_BLUR,
        ],
    ),
    (
        "dof",
        &[
            ludion_renderer::graph::pass::DOF_COC,
            ludion_renderer::graph::pass::DOF,
        ],
    ),
    (
        "paint",
        &[
            ludion_renderer::graph::pass::PAINT_DOWN,
            ludion_renderer::graph::pass::PAINT_TENSOR,
            ludion_renderer::graph::pass::PAINT_FILTER,
            ludion_renderer::graph::pass::PAINT_BLEND,
        ],
    ),
    (
        "ssr",
        &[
            ludion_renderer::graph::pass::HIZ_SEED,
            ludion_renderer::graph::pass::HIZ_REDUCE,
            ludion_renderer::graph::pass::SSR_COLOR_SEED,
            ludion_renderer::graph::pass::SSR_COLOR_REDUCE,
            ludion_renderer::graph::pass::SSR_TRACE,
            ludion_renderer::graph::pass::SSR_BLEND,
        ],
    ),
    (
        "lens",
        &[
            ludion_renderer::graph::pass::LENS_DOWN[0],
            ludion_renderer::graph::pass::LENS_DOWN[1],
            ludion_renderer::graph::pass::LENS_DOWN[2],
            ludion_renderer::graph::pass::LENS_DOWN[3],
            ludion_renderer::graph::pass::LENS_DOWN[4],
            ludion_renderer::graph::pass::LENS_UP[0],
            ludion_renderer::graph::pass::LENS_UP[1],
            ludion_renderer::graph::pass::LENS_UP[2],
            ludion_renderer::graph::pass::LENS_UP[3],
            ludion_renderer::graph::pass::LENS_UP[4],
        ],
    ),
    ("exposure", &[ludion_renderer::graph::pass::EXPOSURE_METER]),
    (
        "screen_fx",
        &[
            ludion_renderer::graph::pass::SCREEN_FX[0],
            ludion_renderer::graph::pass::SCREEN_FX[1],
            ludion_renderer::graph::pass::SCREEN_FX[2],
            ludion_renderer::graph::pass::SCREEN_FX[3],
        ],
    ),
];

/// Pass kinds whose graph names carry a mip suffix (`hiz_reduce_3`): one pass per pyramid level, and
/// the level count depends on the render extent.
const MIPPED_PASS_KINDS: [&str; 2] = [
    ludion_renderer::graph::pass::HIZ_REDUCE,
    ludion_renderer::graph::pass::SSR_COLOR_REDUCE,
];

/// Whether the pass `name` is `member` itself, or — for a mipped kind — `member` plus `_<level>`.
fn pass_matches(member: &str, name: &str) -> bool {
    if member == name {
        return true;
    }
    MIPPED_PASS_KINDS.contains(&member)
        && name
            .strip_prefix(member)
            .and_then(|rest| rest.strip_prefix('_'))
            .is_some_and(|level| !level.is_empty() && level.bytes().all(|b| b.is_ascii_digit()))
}

/// The deepest pyramid level a graph can name: a `u32` extent has at most 32 mips and level 0 is the
/// seed, so reduce passes run `_1` to `_31`.
const MAX_PYRAMID_LEVEL: u32 = 31;

/// Whether a `[passes]` budget key names a pass this engine can produce: a fixed pass name, or a
/// mipped kind with a level suffix in `1..=MAX_PYRAMID_LEVEL`. A bare mipped kind is not a pass
/// (the graph only emits `<kind>_<level>`), so it would never match a measurement.
fn budget_pass_producible(name: &str) -> bool {
    KNOWN_PASS_NAMES.iter().any(|member| {
        if !MIPPED_PASS_KINDS.contains(member) {
            return member == &name;
        }
        name.strip_prefix(member)
            .and_then(|rest| rest.strip_prefix('_'))
            .and_then(|level| level.parse::<u32>().ok())
            .is_some_and(|level| (1..=MAX_PYRAMID_LEVEL).contains(&level))
    })
}

/// Sums the medians of the passes any of the `members` matches that this report actually measured,
/// returning the sum and how many contributed — or `None` when *none* did, which is the group-level
/// form of "producible but unmeasured" and skips rather than fails.
fn measured_sum(report: &ProfileReport, members: &[&str]) -> Option<(f64, usize)> {
    let mut total = 0.0;
    let mut counted = 0usize;
    for pass in &report.gpu.passes {
        if members.iter().any(|m| pass_matches(m, &pass.name))
            && let Some(ms) = pass.median_ms
        {
            total += ms;
            counted += 1;
        }
    }
    (counted > 0).then_some((total, counted))
}

/// Compares the report against the budget, returning one `L4005` diagnostic per over-budget line
/// plus one `L4006` per budget key that matches nothing the profiled engine could ever produce
/// (empty when everything is within budget and every key is producible).
///
/// A budgeted name that is producible but simply absent from *this* report — a `[passes]` entry for
/// a pass a UI-free scene never schedules (`overlay`), or every pass when the run has no GPU adapter
/// — is not a violation: a budget can only be *exceeded* by something that was measured. But a name
/// matching **nothing** producible is not that case: it can only be a rename, a deletion, or a typo,
/// and left unchecked the tripwire it names is permanently disarmed (`ludion explain L4006`).
///
/// The three categories use different producible sets:
/// - **`[systems]`**: the schedule runs every registered system unconditionally each tick (no
///   scene-dependent subset), so [`SimProfile::systems`] — this report's own measured list — already
///   *is* the full producible set for the engine that produced it (as long as at least one frame was
///   measured). A key absent from it cannot be a system this engine will ever run.
/// - **`[passes]`**: the frame graph's pass set is fixed and scene-independent
///   (`KNOWN_PASS_NAMES`), so it is checked against that static list rather than against
///   `report.gpu.passes` (which a missing adapter or a UI-free scene can under-report without that
///   being a mistake).
/// - **`[post_groups]`**: a group name is neither a system nor a pass but a fixed label over a set
///   of passes (`POST_GROUPS`), so it is checked against the group table's own names. The
///   *membership* is deliberately wider than any one run: a group spans every implementation of its
///   effect (both bloom chains), so an absent member is the norm, not a signal. Which is why the
///   skip rule moves up a level — the group is checked when **any** member was measured and skipped
///   only when none was.
///
/// A budget that names any of those GPU lines against a report with no GPU measurement (no adapter,
/// no timestamp queries, or a graph over `PassTimingRing::MAX_PASSES` whose passes are named and
/// untimed) is `L4019` — the skips above are per-scene, never per-machine.
/// `gpu_frame_ms` and `gpu_frame_max_ms` check the frame-spanning GPU time and its tail; a report
/// without a span (also a backend that cannot prove one queue timeline) is `L4019` too.
/// `whole_frame_p99_ms` checks the whole frame's serial p99 and names the worst frame; a report with
/// no `whole_frame` section is `L4036` rather than a skip, for `load_total_ms`'s reason.
///
/// - **`[views]`**: a `RenderView` name, checked against the report's `view:<name>` span row. Over the
///   ceiling is `L4005`; a row with a `null` or `0.0` median is `L4019`; a name with no row while the
///   GPU was measured is `L4006` listing the measured views. A `[views]` line joins the GPU lines
///   above for the no-measurement `L4019`. A `view:` row is never a `[passes]` key.
///
/// `post_total_ms` is the same sum across every group's members, under the same skip rule; it is a
/// ceiling on the whole post chain, so it needs no producible-set check of its own.
/// `cluster_build_ms` is a single named measurement rather than a lookup, so it has no producible
/// set either — it is checked when the report carries a cluster section and skipped when it does
/// not.
/// `frame_total_max_ms` and `[systems_max]` check the worst frame ([`TimingTail::max_ms`]) under the
/// same rules as their median twins, skipped when the report carries no tail.
/// `load_total_ms` checks the report's single-run `load.total_ms`; unlike the lines above, a report
/// with no `load` section is `L4025` rather than a skip, since a live capture would otherwise pass.
/// `extract_ms` is a lookup by name (`"extract"`) into `sim.sequential` rather than a section
/// presence check like `cluster_build_ms` — both the offline driver and a live capture carry that
/// entry, so this line is checkable on either host and skipped only when a report carries no
/// `extract` entry at all.
pub fn check_budget(report: &ProfileReport, budget: &Budget) -> Vec<Diagnostic> {
    let mut over = Vec::new();

    if let Some(limit) = budget.frame_total_ms {
        let measured = report.sim.frame_total_median_ms;
        if measured > limit {
            over.push(exceeded("frame total", "median", measured, limit));
        }
    }

    // A report with no cluster section measured no build, and a budget can only be *exceeded* by
    // something that was measured — the same skip rule `[post_groups]` uses one level up. A live
    // capture always takes that branch, so a budget file gates the same line on whichever host can
    // answer for it and stays quiet on the one that cannot.
    if let (Some(limit), Some(cluster)) = (budget.cluster_build_ms, report.cluster.as_ref())
        && cluster.build_median_ms > limit
    {
        over.push(exceeded(
            "cluster build",
            "median",
            cluster.build_median_ms,
            limit,
        ));
    }

    // Same skip rule as `cluster_build_ms`, but a name lookup rather than a section presence check:
    // both the offline driver's `SEQUENTIAL_NAMES` and a live capture's `LIVE_SEQUENTIAL_NAMES` carry
    // an `extract` entry, so this line is checkable on either host and quiet only when neither does.
    if let (Some(limit), Some(extract)) = (
        budget.extract_ms,
        report.sim.sequential.iter().find(|s| s.name == "extract"),
    ) && extract.median_ms > limit
    {
        over.push(exceeded("extract", "median", extract.median_ms, limit));
    }

    match (budget.load_total_ms, &report.load) {
        (Some(limit), Some(load)) if load.total_ms > limit => {
            over.push(exceeded("load total", "single run", load.total_ms, limit));
        }
        (Some(_), None) => over.push(load_unmeasured()),
        _ => {}
    }

    // The worst-frame ceilings follow the same skip rule: a report without a tail (a live capture, or
    // one predating the field) measured no maximum, and nothing unmeasured can be over budget.
    if let (Some(limit), Some(tail)) = (budget.frame_total_max_ms, &report.sim.frame_total_tail)
        && tail.max_ms > limit
    {
        over.push(exceeded(
            &format!("frame total (worst at frame {})", tail.max_frame),
            "max",
            tail.max_ms,
            limit,
        ));
    }

    let known_systems: Vec<&str> = report.sim.systems.iter().map(|s| s.name.as_str()).collect();
    for (name, &limit) in &budget.systems {
        match report.sim.systems.iter().find(|s| &s.name == name) {
            Some(system) if system.median_ms > limit => over.push(exceeded(
                &format!("system `{name}`"),
                "median",
                system.median_ms,
                limit,
            )),
            Some(_) => {}
            None => over.push(unknown_budget_key("system", name, &known_systems)),
        }
    }

    for (name, &limit) in &budget.systems_max {
        match report.sim.systems.iter().find(|s| &s.name == name) {
            Some(system) => {
                if let Some(tail) = &system.tail
                    && tail.max_ms > limit
                {
                    over.push(exceeded(
                        &format!("system `{name}` (worst at frame {})", tail.max_frame),
                        "max",
                        tail.max_ms,
                        limit,
                    ));
                }
            }
            None => over.push(unknown_budget_key("system", name, &known_systems)),
        }
    }

    // The per-key skips below are right for one scene that never schedules a pass, but a run that
    // measured no GPU at all would skip every line and read as a pass.
    let gates_gpu = !budget.passes.is_empty()
        || !budget.post_groups.is_empty()
        || budget.post_total_ms.is_some()
        || !budget.views.is_empty();
    let gates_frame = budget.gpu_frame_ms.is_some() || budget.gpu_frame_max_ms.is_some();
    let no_gpu = !(report.gpu.available && report.gpu.timestamps_supported)
        || all_passes_untimed(&report.gpu);
    if (gates_gpu && no_gpu) || (gates_frame && report.gpu.frame_median_ms.is_none()) {
        over.push(gpu_unmeasured(report));
    }

    if let (Some(limit), Some(measured)) = (budget.gpu_frame_ms, report.gpu.frame_median_ms)
        && measured > limit
    {
        over.push(exceeded("GPU frame", "median", measured, limit));
    }
    if let (Some(limit), Some(tail)) = (budget.gpu_frame_max_ms, &report.gpu.frame_tail)
        && tail.max_ms > limit
    {
        over.push(exceeded(
            &format!("GPU frame (worst at frame {})", tail.max_frame),
            "max",
            tail.max_ms,
            limit,
        ));
    }

    match (budget.whole_frame_p99_ms, &report.whole_frame) {
        (Some(limit), Some(whole)) if whole.serial.tail.p99_ms > limit => {
            let t = &whole.serial.tail;
            over.push(exceeded(
                &format!(
                    "whole frame, serial: tick + extract + render (worst {:.3} ms at frame {})",
                    t.max_ms, t.max_frame
                ),
                "p99",
                t.p99_ms,
                limit,
            ));
        }
        (Some(_), None) => over.push(whole_frame_unmeasured(report)),
        _ => {}
    }

    for (name, &limit) in &budget.passes {
        // A `view:` row belongs to `[views]`; a `[passes]` key never names one.
        let row = (!name.starts_with("view:"))
            .then(|| report.gpu.passes.iter().find(|p| &p.name == name))
            .flatten();
        match row {
            // A median of exactly 0.0 is a pass that was never stamped (an empty pass on Metal, a
            // stuck timestamp), not a free one: it cannot be told apart from the failure.
            Some(pass) if pass.median_ms == Some(0.0) => over.push(pass_unmeasured(name)),
            Some(pass) => {
                if let Some(measured) = pass.median_ms
                    && measured > limit
                {
                    over.push(exceeded(
                        &format!("GPU pass `{name}`"),
                        "median",
                        measured,
                        limit,
                    ));
                }
            }
            None if budget_pass_producible(name) => {
                // Producible (a fixed frame-graph pass name) but not in this report — a UI-free
                // scene, or no GPU adapter. Not a violation.
            }
            None if MIPPED_PASS_KINDS.contains(&name.as_str()) => over.push(
                unknown_budget_key("GPU pass", name, &KNOWN_PASS_NAMES).with_help(format!(
                    "`{name}` is a pyramid kind: the graph names its passes `{name}_<level>`, one per \
                     mip level — budget the `ssr` post group for the whole pyramid, or a level such as \
                     `{name}_1`"
                )),
            ),
            None => over.push(unknown_budget_key("GPU pass", name, &KNOWN_PASS_NAMES)),
        }
    }

    // A view's span row reads 0.0 or absent when the backend proved none; either is unmeasured, never
    // a pass. With no GPU measurement at all `gpu_unmeasured` above already spoke.
    let measured_views: Vec<&str> = report
        .gpu
        .passes
        .iter()
        .filter_map(|p| p.name.strip_prefix("view:").filter(|n| !n.contains('/')))
        .collect();
    for (name, &limit) in &budget.views {
        match report
            .gpu
            .passes
            .iter()
            .find(|p| p.name == format!("view:{name}"))
        {
            Some(row) => match row.median_ms {
                Some(measured) if measured > limit => over.push(exceeded(
                    &format!("view `{name}`"),
                    "median GPU span",
                    measured,
                    limit,
                )),
                Some(measured) if measured != 0.0 => {}
                _ => over.push(view_unmeasured(name)),
            },
            None if no_gpu => {}
            None => over.push(unknown_budget_key("view", name, &measured_views)),
        }
    }

    let group_names: Vec<&str> = POST_GROUPS.iter().map(|(name, _)| *name).collect();
    for (name, &limit) in &budget.post_groups {
        match POST_GROUPS.iter().find(|(group, _)| group == name) {
            Some((_, members)) => {
                // No member measured — the whole effect was absent from this run (or there was no
                // adapter). Nothing was measured, so nothing can be over budget.
                if let Some((measured, counted)) = measured_sum(report, members)
                    && measured > limit
                {
                    over.push(exceeded(
                        &format!("post group `{name}` ({counted} passes)"),
                        "summed medians",
                        measured,
                        limit,
                    ));
                }
            }
            None => over.push(unknown_budget_key("post group", name, &group_names)),
        }
    }

    if let Some(limit) = budget.post_total_ms {
        let members: Vec<&str> = POST_GROUPS
            .iter()
            .flat_map(|(_, members)| members.iter().copied())
            .collect();
        if let Some((measured, counted)) = measured_sum(report, &members)
            && measured > limit
        {
            over.push(exceeded(
                &format!("post total ({counted} passes)"),
                "summed medians",
                measured,
                limit,
            ));
        }
    }

    over
}

/// Whether the report names passes but timed none of them.
fn all_passes_untimed(gpu: &GpuProfile) -> bool {
    !gpu.passes.is_empty() && gpu.passes.iter().all(|p| p.median_ms.is_none())
}

/// Builds the `L4019` for a budgeted `[passes]` entry whose median read exactly 0.0.
fn pass_unmeasured(name: &str) -> Diagnostic {
    Diagnostic::new(
        code::BUDGET_GPU_UNMEASURED,
        format!("budget gates GPU pass `{name}`, but its median read exactly 0.0 ms: not measured"),
    )
    .with_help(
        "an empty pass, or a timestamp that never advanced, reads 0.0; remove the pass from \
         `[passes]` if it is empty in the calibration scene",
    )
}

/// Builds the `L4019` for a budgeted `[views]` entry whose span read `null` or exactly 0.0.
fn view_unmeasured(name: &str) -> Diagnostic {
    Diagnostic::new(
        code::BUDGET_GPU_UNMEASURED,
        format!("budget gates view `{name}`, but its GPU span was not measured (null or 0.0 ms)"),
    )
    .with_help(
        "this backend proved no frame span for the view; run the check on the pinned box the budget \
         was calibrated on, or remove the view from `[views]`",
    )
}

/// Builds the `L4019` for a budget that gates GPU timings against a run that measured none.
fn gpu_unmeasured(report: &ProfileReport) -> Diagnostic {
    let why = if !report.gpu.available {
        "no GPU adapter was available"
    } else if !report.gpu.timestamps_supported {
        "the GPU adapter has no timestamp queries"
    } else if all_passes_untimed(&report.gpu) {
        "the graph schedules more passes than the timing ring holds, so they are named and untimed"
    } else {
        "this backend cannot prove one queue timeline for a frame"
    };
    Diagnostic::new(
        code::BUDGET_GPU_UNMEASURED,
        format!(
            "budget gates GPU timings (`[passes]`, `[post_groups]`, `[views]`, `post_total_ms`, \
             `gpu_frame_ms` or `gpu_frame_max_ms`) but none were measured: {why}"
        ),
    )
    .with_help(
        "run the check on the pinned box whose adapter the budget was calibrated on, or remove the \
         GPU lines from a CPU-only budget",
    )
}

/// Builds the `L4025` for a budget that gates the load total against a report with no load section.
fn load_unmeasured() -> Diagnostic {
    Diagnostic::new(
        code::BUDGET_LOAD_UNMEASURED,
        "budget gates `load_total_ms` but the report has no load section: this run measured no load",
    )
    .with_help(
        "measure with `ludion profile --scene …` or a game's `--profile` (both observe the load); \
         live captures and `--profile-replay` never carry one",
    )
}

/// Builds the `L4036` for a budget that gates the whole frame against a report without that section.
fn whole_frame_unmeasured(report: &ProfileReport) -> Diagnostic {
    let why = whole_frame_absence(report);
    Diagnostic::new(
        code::BUDGET_WHOLE_FRAME_UNMEASURED,
        format!(
            "budget gates `whole_frame_p99_ms` but the report has no whole_frame section: {why}"
        ),
    )
    .with_help(
        "measure with `ludion profile --scene … --whole-frame` or a game's `--profile … \
         --whole-frame` on the pinned box the budget was calibrated on",
    )
}

/// Why `report` has no whole-frame section. The offline driver always fills the CPU-side `cluster`
/// section, so its absence marks a replay profile (which fills sim tails) or a live capture.
fn whole_frame_absence(report: &ProfileReport) -> &'static str {
    if report.cluster.is_none() && report.sim.frame_total_tail.is_some() {
        "this report is a replay profile (`--profile-replay`), which measures the sim only"
    } else if report.cluster.is_none() {
        "this report is a live capture (or predates the section)"
    } else if !report.gpu.available {
        "no GPU adapter was available"
    } else {
        "the run did not measure the whole frame; pass `--whole-frame`, or let `--check` / \
         `--profile-check` turn it on by naming `whole_frame_p99_ms`"
    }
}

/// Builds one `L4006` for a budget key matching no producible name, naming the nearest known name
/// (registration order, or the fixed pass order) as the likely fix if one is close enough to plausibly
/// be a typo or a stale rename.
fn unknown_budget_key(kind: &str, name: &str, known: &[&str]) -> Diagnostic {
    let message = format!(
        "budget names {kind} `{name}`, which does not match any {kind} name this profile run could \
         ever produce"
    );
    let help = match suggest::nearest(name, known.iter().copied()) {
        Some(nearest) => format!(
            "nearest known {kind} name is `{nearest}` — likely a rename or typo; fix the budget key, \
             or remove the entry if the {kind} was intentionally deleted"
        ),
        None => format!(
            "no known {kind} name is close enough to be an obvious typo — check for a deleted {kind} \
             or a stale budget entry"
        ),
    };
    Diagnostic::new(code::BUDGET_UNKNOWN_KEY, message).with_help(help)
}

/// Builds one `L4005` for an over-budget line, naming the measured value and the ceiling it crossed.
/// `statistic` names what the number *is* — a single line's `median`, or a group's `summed medians`
/// — so a reader can tell one pass from an aggregate over several without consulting the budget.
fn exceeded(what: &str, statistic: &str, measured_ms: f64, limit_ms: f64) -> Diagnostic {
    Diagnostic::new(
        code::BUDGET_EXCEEDED,
        format!("{what}: {statistic} {measured_ms:.3} ms exceeds budget {limit_ms:.3} ms"),
    )
    .with_help(
        "confirm the regression reproduces with another `ludion profile` run, then fix the code that \
         got slower — re-calibrate the budget only if the new cost is intended and permanent",
    )
}

/// Builds the `L4004` for an unreadable or invalid budget file.
fn budget_invalid(path: &Path, detail: String) -> Diagnostic {
    Diagnostic::new(
        code::BUDGET_FILE_INVALID,
        format!(
            "`{}` is not a valid profile budget: {detail}",
            path.display()
        ),
    )
    .with_help(
        "a budget is TOML: optional `threads` and `quality` keys, `frame_total_ms`, `frame_total_max_ms`, `post_total_ms`, \
         `cluster_build_ms`, `extract_ms`, `load_total_ms`, `gpu_frame_ms`, `gpu_frame_max_ms` and `whole_frame_p99_ms` scalars, and `[systems]`, \
         `[systems_max]`, `[passes]`, `[post_groups]` and `[views]` tables of millisecond ceilings — see \
         `ludion explain L4004`",
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use ludion_core::par;
    use ludion_renderer::RenderScene;
    use schemars::JsonSchema;
    use serde::{Deserialize, Serialize};

    #[derive(Serialize, Deserialize, JsonSchema, Clone, Copy)]
    struct Counter {
        n: i64,
    }

    /// A system that both mutates a component and advances the RNG, so the `WorldHash` genuinely
    /// depends on how many ticks ran — the strongest form of the determinism check.
    fn bump(world: &mut World, _ctx: &ludion_ecs::SystemCtx) {
        let step = world
            .resource_mut::<ludion_core::rng::DeterministicRng>()
            .unwrap()
            .next_u32() as i64;
        for (counter,) in world.query::<(&mut Counter,)>() {
            counter.n += 1 + step;
        }
    }

    use ludion_ecs::World;

    fn counter_engine() -> Engine {
        Engine::builder()
            .components(|reg| reg.register::<Counter>("Counter"))
            .system("bump", bump)
            .build()
            .unwrap()
    }

    const SCENE: &str =
        "format: 1\nseed: 7\nentities:\n  - components:\n      Counter:\n        n: 0\n";

    /// The `sequential` section a hand-built report carries: the fixed three, one flat number each.
    fn sample_sequential() -> Vec<SystemTiming> {
        SEQUENTIAL_NAMES
            .iter()
            .map(|name| SystemTiming {
                name: (*name).to_string(),
                median_ms: 0.01,
                tail: None,
            })
            .collect()
    }

    /// An engine that captures `a` at frame 5 and restores it at frame 8, once each.
    fn checkpointing_engine() -> Engine {
        let restored = std::sync::atomic::AtomicBool::new(false);
        Engine::builder()
            .checkpoints(crate::CheckpointConfig { max_slots: 2 })
            .components(|reg| reg.register::<Counter>("Counter"))
            .system("bump", bump)
            .system("director", move |world, ctx| {
                let frame = ctx.frame.as_u64();
                let checkpoints = world.resource_mut::<crate::Checkpoints>().unwrap();
                if frame == 5 {
                    checkpoints.capture("a");
                } else if frame == 8 && !restored.swap(true, std::sync::atomic::Ordering::Relaxed) {
                    checkpoints.restore("a");
                }
            })
            .build()
            .unwrap()
    }

    /// A counter game, capturing at frame 5 and restoring at frame 8, whose last system panics on
    /// the tick that starts at frame `doom`.
    fn doomed_engine(doom: u64) -> Engine {
        let mut engine = Engine::builder()
            .checkpoints(crate::CheckpointConfig { max_slots: 2 })
            .components(|reg| reg.register::<Counter>("Counter"))
            .system("bump", bump)
            .system("director", |world, ctx| {
                let checkpoints = world.resource_mut::<crate::Checkpoints>().unwrap();
                match ctx.frame.as_u64() {
                    5 => checkpoints.capture("a"),
                    8 => checkpoints.restore("a"),
                    _ => {}
                }
            })
            .system("doomed", move |_, ctx| {
                assert!(ctx.frame.as_u64() != doom, "doomed");
            })
            .build()
            .unwrap();
        engine.load_inline_scene(SCENE).unwrap();
        engine
    }

    fn assert_profile_fails_on_the_panic(engine: &mut Engine) {
        let diagnostics = profile_engine(engine, "doomed".to_string(), 12, 2)
            .expect_err("a run that panicked is not a clean run");
        assert_eq!(diagnostics.len(), 1, "{diagnostics:?}");
        assert_eq!(diagnostics[0].code, code::SYSTEM_PANICKED);
    }

    #[test]
    fn a_panic_in_the_warmup_fails_the_profile() {
        assert_profile_fails_on_the_panic(&mut doomed_engine(1));
    }

    #[test]
    fn a_panic_in_the_measured_window_fails_the_profile() {
        assert_profile_fails_on_the_panic(&mut doomed_engine(6));
    }

    #[test]
    fn a_failed_profile_puts_the_observer_back_and_disarms_checkpoint_timing() {
        #[derive(Clone, Default)]
        struct Counting(Arc<Mutex<u32>>);
        impl ExtractObserver for Counting {
            fn begin(&mut self, _phase: ExtractPhase) {
                *self.0.lock().unwrap() += 1;
            }
            fn end(&mut self, _phase: ExtractPhase) {}
        }
        let mut engine = doomed_engine(6);
        let counting = Counting::default();
        engine.set_extract_observer(Some(Box::new(counting.clone())));
        assert_profile_fails_on_the_panic(&mut engine);

        let after_profile = *counting.0.lock().unwrap();
        let _ = measure_sequential(&mut engine);
        assert!(
            *counting.0.lock().unwrap() > after_profile,
            "the caller's observer is back"
        );
        // The restore at frame 8 is still ahead.
        engine.driver_mut().resume();
        for _ in 0..4 {
            engine.advance_live();
        }
        assert!(
            engine.take_checkpoint_samples().is_empty(),
            "checkpoint timing is off"
        );
    }

    #[test]
    fn profile_sim_reports_checkpoint_timings_over_the_measured_window() {
        let mut engine = checkpointing_engine();
        engine.load_inline_scene(SCENE).unwrap();
        let (_, _, sections) = profile_sim(&mut engine, 12, 1).unwrap();
        let timings = sections
            .checkpoints
            .expect("the window captured and restored")
            .timings;
        let names: Vec<&str> = timings.iter().map(|t| t.name.as_str()).collect();
        assert_eq!(names, ["checkpoint_capture", "checkpoint_restore"]);
        for timing in &timings {
            assert_eq!(timing.count, 1);
            assert!(timing.median_ms >= 0.0 && timing.max_ms >= timing.median_ms);
        }
        assert!(
            engine.take_checkpoint_samples().is_empty(),
            "profile_sim disarms the timing"
        );
    }

    #[test]
    fn checkpoint_timing_is_off_unless_armed_and_never_moves_the_hash() {
        let mut disarmed = checkpointing_engine();
        disarmed.load_inline_scene(SCENE).unwrap();
        let mut armed = checkpointing_engine();
        armed.load_inline_scene(SCENE).unwrap();
        armed.set_checkpoint_timing(true);
        for _ in 0..12 {
            disarmed.advance_live();
            armed.advance_live();
        }
        assert!(disarmed.take_checkpoint_samples().is_empty());
        let samples = armed.take_checkpoint_samples();
        assert_eq!(samples.len(), 2, "one capture and one restore");
        assert_eq!(disarmed.world_hash().unwrap(), armed.world_hash().unwrap());
    }

    #[test]
    fn profile_sim_has_no_checkpoint_section_without_a_store() {
        let mut engine = counter_engine();
        engine.load_inline_scene(SCENE).unwrap();
        let (_, _, sections) = profile_sim(&mut engine, 3, 1).unwrap();
        assert!(sections.checkpoints.is_none());
    }

    #[test]
    fn the_replay_window_counts_produced_frames_for_checkpoint_samples() {
        let at = |frame| CheckpointSample {
            key: crate::perf_live::CheckpointKey::Capture,
            ms: 1.0,
            frame: ludion_core::time::FrameIndex::new(frame),
        };
        // The tick that starts at frame 4 produces frame 5.
        assert!(in_produced_window(&at(4), 5, 7));
        assert!(in_produced_window(&at(6), 5, 7));
        assert!(!in_produced_window(&at(3), 5, 7));
        assert!(!in_produced_window(&at(7), 5, 7));
    }

    #[test]
    fn reduce_exposure_takes_medians_and_counts_clamps() {
        let reading = |correction_ev: f32, clamped| MeterReading {
            correction_ev,
            mean_log2: -2.0,
            weight: 1.0,
            clamped,
        };
        assert!(reduce_exposure(&[]).is_none());
        let profile =
            reduce_exposure(&[reading(-1.0, false), reading(3.0, true), reading(1.0, true)])
                .expect("readings reduce");
        assert_eq!(profile.sampled_frames, 3);
        assert_eq!(profile.correction_ev_median, 1.0);
        assert_eq!(profile.mean_log2_median, -2.0);
        assert_eq!(profile.clamped_frames, 2);
    }

    #[test]
    fn observer_does_not_change_world_hash() {
        // Drive one engine the ordinary way, another through the observed profile path; the hooked
        // run must leave the world in bit-identical state.
        let mut plain = counter_engine();
        plain.load_inline_scene(SCENE).unwrap();
        for _ in 0..50 {
            plain.advance_live();
        }
        let plain_hash = plain.world_hash().unwrap();

        let mut observed = counter_engine();
        observed.observe_load();
        observed.load_inline_scene(SCENE).unwrap();
        let load = finish_load(&mut observed).expect("an observed load reports");
        assert!(load.scene_ms.is_finite() && load.scene_ms >= 0.0);
        assert!(load.docs_ms.is_finite() && load.docs_ms >= 0.0);
        let mut observer = TimingObserver::default();
        for _ in 0..50 {
            observer.reset();
            assert!(observed.advance_observed(&mut observer));
        }
        let observed_hash = observed.world_hash().unwrap();

        assert_eq!(
            plain_hash, observed_hash,
            "attaching the schedule observer must not perturb the WorldHash"
        );
        // And the hook actually saw the system each tick.
        assert!(observer.frame.iter().any(|(name, _)| *name == "bump"));
    }

    #[test]
    fn advance_live_observed_does_not_change_world_hash() {
        let mut plain = counter_engine();
        plain.load_inline_scene(SCENE).unwrap();
        for _ in 0..50 {
            plain.advance_live();
        }
        let plain_hash = plain.world_hash().unwrap();

        let mut observed = counter_engine();
        observed.load_inline_scene(SCENE).unwrap();
        let mut observer = TimingObserver::default();
        for _ in 0..50 {
            observer.reset();
            assert!(observed.advance_live_observed(&mut observer));
        }
        let observed_hash = observed.world_hash().unwrap();

        assert_eq!(
            plain_hash, observed_hash,
            "the observed live tick must not perturb the WorldHash"
        );
        assert!(observer.frame.iter().any(|(name, _)| *name == "bump"));
    }

    /// A one-triangle mesh document binding `../textures/t.png` as its base-colour map.
    const TEXTURED_MESH: &str = "format: 1
kind: mesh
positions:
  - 0.0
  - 0.0
  - 0.0
  - 1.0
  - 0.0
  - 0.0
  - 0.0
  - 1.0
  - 0.0
uvs:
  - 0.0
  - 0.0
  - 1.0
  - 0.0
  - 0.0
  - 1.0
base_color_texture:
  path: ../textures/t.png
indices:
  - 0
  - 1
  - 2
";

    fn mesh_entity(asset: &str) -> String {
        format!(
            "  - components:
      Mesh:
        shape:
          asset: {asset}
"
        )
    }

    fn counters<'a>(load: &'a LoadProfile, kind: &str) -> &'a AssetLoadCounters {
        load.assets
            .iter()
            .find(|a| a.kind == kind)
            .expect("every kind is listed")
    }

    #[test]
    fn needs_gpu_load_profile_counts_decodes_and_reuse() {
        let dir = std::env::temp_dir().join(format!("ludion-load-profile-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("meshes")).unwrap();
        std::fs::create_dir_all(dir.join("textures")).unwrap();
        let texture = ludion_assets::encode_png(1, 1, &[200, 20, 30, 255]).unwrap();
        let sprite = ludion_assets::encode_png(2, 2, &[10; 16]).unwrap();
        std::fs::write(dir.join("textures/t.png"), &texture).unwrap();
        std::fs::write(dir.join("textures/s.png"), &sprite).unwrap();
        std::fs::write(dir.join("meshes/a.mesh.yaml"), TEXTURED_MESH).unwrap();
        std::fs::write(dir.join("meshes/b.mesh.yaml"), TEXTURED_MESH).unwrap();

        let mut scene = String::from(
            "format: 1
entities:
",
        );
        for _ in 0..3 {
            scene.push_str(&mesh_entity("meshes/a.mesh.yaml"));
        }
        scene.push_str(&mesh_entity("meshes/b.mesh.yaml"));
        scene.push_str(
            "  - components:
      Sprite:
        texture: textures/s.png
        size:
          - 1.0
          - 1.0
",
        );

        let mut engine = Engine::with_project_root(&dir);
        engine.observe_load();
        engine.load_inline_scene(&scene).unwrap();
        let load = measure_load(&mut engine).unwrap().expect("observed");

        let names: Vec<&str> = load.assets.iter().map(|a| a.kind.as_str()).collect();
        let expected: Vec<&str> = LoadKind::ALL.iter().map(|k| k.name()).collect();
        assert_eq!(names, expected);
        let doc_len = TEXTURED_MESH.len() as u64;
        let mesh = counters(&load, "mesh");
        assert_eq!(
            (mesh.decoded, mesh.reused, mesh.bytes_read),
            (2, 0, 2 * doc_len)
        );
        let tex = counters(&load, "texture");
        assert_eq!(
            (tex.decoded, tex.reused, tex.bytes_read),
            (2, 0, texture.len() as u64 + sprite.len() as u64),
            "the map two meshes share is one decode"
        );
        for kind in [
            "voxel",
            "voxel_grid",
            "assembly",
            "character",
            "prefab_clips",
            "atlas",
        ] {
            let c = counters(&load, kind);
            assert_eq!((c.decoded, c.reused, c.bytes_read), (0, 0, 0), "{kind}");
        }

        // A second window over the same, still-warm cache decodes nothing.
        engine.observe_load();
        let again = measure_load(&mut engine).unwrap().expect("observed");
        assert_eq!(counters(&again, "mesh").decoded, 0);
        assert_eq!(counters(&again, "mesh").reused, 2);
        assert_eq!(counters(&again, "texture").decoded, 0);
        assert_eq!(counters(&again, "texture").reused, 1);
        assert!(again.first_frame_ms.is_some());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A cooked read counts apart from a decode, and a report written before the field existed
    /// reads back with zero.
    #[test]
    fn load_profile_counts_cooked_reads_apart() {
        let mut clock = LoadClock::default();
        clock.decoded(LoadKind::Texture, "a.png", 10);
        clock.cooked(LoadKind::Texture, "b.ktx2", 20);
        clock.cooked(LoadKind::Texture, "c.ktx2", 30);
        let load = clock.finish();
        let tex = counters(&load, "texture");
        assert_eq!((tex.decoded, tex.cooked, tex.bytes_read), (1, 2, 60));
        assert_eq!(counters(&load, "mesh").cooked, 0);

        let mut json = serde_json::to_value(tex).unwrap();
        assert_eq!(json["cooked"], 2);
        json.as_object_mut().unwrap().remove("cooked");
        let old: AssetLoadCounters = serde_json::from_value(json).unwrap();
        assert_eq!(old.cooked, 0);
    }

    /// The prefetch drops its failures: the extract that follows reports them exactly as it does on a
    /// cold cache with no prefetch at all.
    #[test]
    fn prefetch_failures_surface_through_extract_unchanged() {
        let dir = std::env::temp_dir().join(format!("ludion-prefetch-fail-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("meshes")).unwrap();
        std::fs::create_dir_all(dir.join("textures")).unwrap();
        std::fs::write(dir.join("textures/t.png"), b"not a png").unwrap();
        std::fs::write(dir.join("meshes/a.mesh.yaml"), TEXTURED_MESH).unwrap();
        let scene = format!(
            "format: 1
entities:
{}{}  - components:
      Sprite:
        texture: textures/missing.png
        size:
          - 1.0
          - 1.0
",
            mesh_entity("meshes/missing.mesh.yaml"),
            mesh_entity("meshes/a.mesh.yaml"),
        );

        let mut engine = Engine::with_project_root(&dir);
        engine.load_inline_scene(&scene).unwrap();
        let prefetched = engine.extract_render_scene(320, 180);
        let cold = crate::extract::extract_through(
            engine.world(),
            (320, 180),
            ludion_assets::AssetRoot::content(&dir),
            &mut crate::asset_cache::AssetCache::new(),
            ludion_core::time::SimTime::from_ticks(0, ludion_core::time::TickRate::DEFAULT),
            ludion_renderer::QualityParams::FULL.particle_density,
            None,
            &mut Vec::new(),
        );
        let _ = std::fs::remove_dir_all(&dir);

        let (prefetched, cold) = (prefetched.err().unwrap(), cold.err().unwrap());
        assert!(!cold.is_empty());
        assert_eq!(format!("{prefetched:?}"), format!("{cold:?}"));
    }

    /// After a load's first extract every walked asset is cached, and each kind decoded exactly its
    /// unique files: the map two meshes share counts once.
    #[test]
    fn first_extract_after_a_load_is_all_hits() {
        let dir = std::env::temp_dir().join(format!("ludion-first-extract-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("meshes")).unwrap();
        std::fs::create_dir_all(dir.join("textures")).unwrap();
        let png = ludion_assets::encode_png(1, 1, &[200, 20, 30, 255]).unwrap();
        std::fs::write(dir.join("textures/t.png"), &png).unwrap();
        std::fs::write(dir.join("textures/s.png"), &png).unwrap();
        std::fs::write(dir.join("meshes/a.mesh.yaml"), TEXTURED_MESH).unwrap();
        std::fs::write(dir.join("meshes/b.mesh.yaml"), TEXTURED_MESH).unwrap();
        let scene = format!(
            "format: 1
entities:
{}{}  - components:
      Sprite:
        texture: textures/s.png
        size:
          - 1.0
          - 1.0
",
            mesh_entity("meshes/a.mesh.yaml"),
            mesh_entity("meshes/b.mesh.yaml"),
        );

        let mut engine = Engine::with_project_root(&dir);
        engine.observe_load();
        engine.load_inline_scene(&scene).unwrap();
        engine.extract_render_scene(320, 180).unwrap();
        let load = finish_load(&mut engine).expect("observed");
        let cache = engine.asset_cache();
        for mesh in ["meshes/a.mesh.yaml", "meshes/b.mesh.yaml"] {
            assert!(cache.contains_mesh(mesh), "{mesh}");
        }
        assert!(cache.contains_mesh_map("textures/t.png"));
        assert!(cache.contains("textures/s.png"));
        let _ = std::fs::remove_dir_all(&dir);

        assert_eq!(counters(&load, "mesh").decoded, 2);
        assert_eq!(counters(&load, "texture").decoded, 2);
    }

    /// A scratch project for the retain tests: meshes `a`, `s` (shared) and `b`, each binding its own
    /// base-colour map, `a` and `s` also binding `shared.png` as their emissive map, plus one loose
    /// sprite PNG per scene.
    fn retain_project(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("ludion-retain-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("meshes")).unwrap();
        std::fs::create_dir_all(dir.join("textures")).unwrap();
        let png = |red: u8| ludion_assets::encode_png(1, 1, &[red, 20, 30, 255]).unwrap();
        for (name, red) in [
            ("a", 10),
            ("s", 20),
            ("b", 30),
            ("shared", 40),
            ("sp_a", 50),
            ("sp_b", 60),
        ] {
            std::fs::write(dir.join(format!("textures/{name}.png")), png(red)).unwrap();
        }
        for (name, shared) in [("a", true), ("s", true), ("b", false)] {
            let mut doc = TEXTURED_MESH.replace("t.png", &format!("{name}.png"));
            if shared {
                doc.push_str("emissive_texture:\n  path: ../textures/shared.png\n");
            }
            std::fs::write(dir.join(format!("meshes/{name}.mesh.yaml")), doc).unwrap();
        }
        dir
    }

    /// A scene naming `meshes` (by stem) and one loose sprite.
    fn retain_scene(meshes: &[&str], sprite: &str) -> String {
        let mut scene = String::from("format: 1\nentities:\n");
        for mesh in meshes {
            scene.push_str(&mesh_entity(&format!("meshes/{mesh}.mesh.yaml")));
        }
        scene.push_str(&format!(
            "  - components:
      Sprite:
        texture: textures/{sprite}.png
        size:
          - 1.0
          - 1.0
"
        ));
        scene
    }

    /// Loads `scene` and runs its first extract.
    fn load_and_extract(engine: &mut Engine, scene: &str) -> RenderScene {
        engine.load_inline_scene(scene).unwrap();
        engine.extract_render_scene(320, 180).unwrap()
    }

    #[test]
    fn a_second_scene_reuses_what_it_shares() {
        let dir = retain_project("shares");
        let mut engine = Engine::with_project_root(&dir);
        load_and_extract(&mut engine, &retain_scene(&["a", "s"], "sp_a"));

        engine.observe_load();
        load_and_extract(&mut engine, &retain_scene(&["b", "s"], "sp_b"));
        let load = finish_load(&mut engine).expect("observed");

        let mesh = counters(&load, "mesh");
        assert_eq!((mesh.decoded, mesh.reused), (1, 1), "b decoded, s reused");
        let texture = counters(&load, "texture");
        assert_eq!(texture.decoded, 2, "b.png and sp_b.png are B's own");
        assert!(texture.reused >= 1, "the shared map is held");
        let cache = engine.asset_cache();
        assert!(!cache.contains_mesh("meshes/a.mesh.yaml"));
        assert!(!cache.contains_mesh_map("textures/a.png"));
        assert!(!cache.contains("textures/sp_a.png"));
        assert!(cache.contains_mesh_map("textures/shared.png"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_edited_shared_map_decodes_again_and_nothing_else() {
        let dir = retain_project("edited");
        let mut engine = Engine::with_project_root(&dir);
        let scene = retain_scene(&["a", "s"], "sp_a");
        let before = load_and_extract(&mut engine, &scene);

        let edited = ludion_assets::encode_png(1, 1, &[99, 20, 30, 255]).unwrap();
        std::fs::write(dir.join("textures/shared.png"), &edited).unwrap();
        engine.observe_load();
        let after = load_and_extract(&mut engine, &scene);
        let load = finish_load(&mut engine).expect("observed");

        assert_eq!(counters(&load, "texture").decoded, 1, "only shared.png");
        assert!(
            counters(&load, "texture").reused >= 3,
            "the sprite and both own maps"
        );
        assert_eq!(counters(&load, "mesh").decoded, 2, "a and s name it");
        assert_eq!(counters(&load, "mesh").reused, 0);
        let hashes = |scene: &RenderScene| -> Vec<u64> {
            scene.mesh_assets.iter().map(|mesh| mesh.hash).collect()
        };
        assert_eq!(hashes(&before).len(), 2);
        assert!(
            hashes(&before)
                .iter()
                .zip(hashes(&after))
                .all(|(old, new)| *old != new),
            "both meshes carry the edited map's hash"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_b_a_decodes_only_what_b_evicted() {
        let dir = retain_project("aba");
        let mut engine = Engine::with_project_root(&dir);
        let a = retain_scene(&["a", "s"], "sp_a");
        load_and_extract(&mut engine, &a);
        load_and_extract(&mut engine, &retain_scene(&["b", "s"], "sp_b"));

        engine.observe_load();
        load_and_extract(&mut engine, &a);
        let load = finish_load(&mut engine).expect("observed");

        assert_eq!(counters(&load, "mesh").decoded, 1, "a only; s is held");
        assert_eq!(counters(&load, "texture").decoded, 2, "a.png and sp_a.png");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_switch_chain_holds_only_the_current_world() {
        let dir = retain_project("chain");
        let scene = |mesh: &str, sprite: &str| {
            let mut text = retain_scene(&[mesh], sprite);
            text.push_str(
                "  - name: anchor
    components:
      Transform:
        translation:
          - 0.0
          - 0.0
          - 0.0
",
            );
            text
        };
        let scenes = [("a", "sp_a"), ("s", "sp_b"), ("b", "sp_a")];
        let mut engine = Engine::with_project_root(&dir);
        load_and_extract(&mut engine, &scene(scenes[0].0, scenes[0].1));
        for (index, (mesh, sprite)) in scenes.iter().enumerate() {
            if index > 0 {
                let text = scene(mesh, sprite);
                std::fs::write(dir.join(format!("district{index}.yaml")), &text).unwrap();
                let switch = crate::transition::SwitchTo {
                    scene_path: format!("district{index}.yaml"),
                    spawn_anchor: "anchor".into(),
                    carry: vec![],
                };
                crate::transition::perform(&mut engine, switch, &text).unwrap();
                engine.extract_render_scene(320, 180).unwrap();
            }
            let cache = engine.asset_cache();
            for other in ["a", "s", "b"] {
                let held = other == *mesh;
                let key = format!("meshes/{other}.mesh.yaml");
                assert_eq!(cache.contains_mesh(&key), held, "scene {index}: {key}");
                let own = format!("textures/{other}.png");
                assert_eq!(cache.contains_mesh_map(&own), held, "scene {index}: {own}");
            }
            // `a` and `s` both bind `shared.png`; `b` does not.
            assert_eq!(
                cache.contains_mesh_map("textures/shared.png"),
                *mesh != "b",
                "scene {index}"
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The old clear's case: the same path holding new bytes at the next load is never served stale.
    #[test]
    fn same_path_new_bytes_is_never_served_stale() {
        let dir = retain_project("stale");
        let mut engine = Engine::with_project_root(&dir);
        let scene = retain_scene(&[], "sp_a");
        load_and_extract(&mut engine, &scene);

        let new = ludion_assets::encode_png(1, 1, &[77, 20, 30, 255]).unwrap();
        std::fs::write(dir.join("textures/sp_a.png"), &new).unwrap();
        let extracted = load_and_extract(&mut engine, &scene);

        let hash = ludion_assets::content_hash(&new);
        assert!(
            extracted
                .textures
                .iter()
                .any(|texture| texture.hash == hash)
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn needs_gpu_observed_load_fills_render_phases() {
        let dir = std::env::temp_dir().join(format!("ludion-load-phases-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("meshes")).unwrap();
        std::fs::create_dir_all(dir.join("textures")).unwrap();
        let texture = ludion_assets::encode_png(1, 1, &[200, 20, 30, 255]).unwrap();
        std::fs::write(dir.join("textures/t.png"), &texture).unwrap();
        std::fs::write(dir.join("meshes/a.mesh.yaml"), TEXTURED_MESH).unwrap();
        let scene = format!(
            "format: 1
entities:
{}",
            mesh_entity("meshes/a.mesh.yaml")
        );

        let mut engine = Engine::with_project_root(&dir);
        engine.observe_load();
        engine.load_inline_scene(&scene).unwrap();
        let load = measure_load(&mut engine).unwrap().expect("observed");
        let _ = std::fs::remove_dir_all(&dir);

        let (Some(first_frame), Some(init), Some(upload)) = (
            load.first_frame_ms,
            load.renderer_init_ms,
            load.gpu_upload_ms,
        ) else {
            eprintln!("skipping: no GPU adapter available (L2003)");
            return;
        };
        assert!(first_frame >= 0.0 && init >= 0.0 && upload >= 0.0);
        let phases = load.scene_ms
            + load.docs_ms
            + load.mesh_ms
            + load.texture_ms
            + load.other_ms
            + first_frame
            + init
            + upload
            + load.voxelize_ms.unwrap_or(0.0)
            + load.gi_bake_ms.unwrap_or(0.0)
            + load.probe_bake_ms.unwrap_or(0.0);
        assert!(
            load.total_ms >= phases - 1e-6,
            "total {} ms is less than its phases' {phases} ms",
            load.total_ms
        );
    }

    #[test]
    fn sequential_measurements_do_not_change_world_hash() {
        // Same contract as `observer_does_not_change_world_hash`, one level up: a full profiled run
        // — which hashes, extracts, and drains a zero-tick `sim.step` after every tick — must leave
        // the world where an unprofiled run of the same tick count leaves it. The extra `sim.step`
        // is the sharp edge: it pauses the driver, and a run that forgot to restore the run state
        // would tick once and then stand still, which this catches as a hash mismatch.
        let mut plain = counter_engine();
        plain.load_inline_scene(SCENE).unwrap();
        for _ in 0..50 {
            plain.advance_live();
        }
        let plain_hash = plain.world_hash().unwrap();

        let mut profiled = counter_engine();
        profiled.load_inline_scene(SCENE).unwrap();
        let (sim, samples, _) = profile_sim(&mut profiled, 40, 10).unwrap();

        assert_eq!(
            plain_hash,
            profiled.world_hash().unwrap(),
            "the sequential measurements must not perturb the WorldHash"
        );
        assert_eq!(profiled.frame().as_u64(), 50, "no tick was added or lost");
        assert_eq!(profiled.run_state(), RunState::Running);
        assert_eq!(sim.sequential.len(), SEQUENTIAL_NAMES.len());
        assert_eq!(
            samples.frames.len(),
            40,
            "one column entry per measured frame"
        );
    }

    #[test]
    fn profiled_run_reports_the_sequential_section() {
        let mut engine = counter_engine();
        engine.load_inline_scene(SCENE).unwrap();
        let (sim, _samples, _) = profile_sim(&mut engine, 8, 1).unwrap();

        let names: Vec<&str> = sim.sequential.iter().map(|t| t.name.as_str()).collect();
        assert_eq!(names, SEQUENTIAL_NAMES);
        for timing in &sim.sequential {
            assert!(
                timing.median_ms.is_finite() && timing.median_ms >= 0.0,
                "`{}` is not a measurement: {} ms",
                timing.name,
                timing.median_ms
            );
        }

        // Hashing and extraction walk the world, so on any world they cost measurably more than the
        // clock's ~100 ns granularity. `command_drain` is deliberately not held to that: a zero-tick
        // dispatch is world-size independent and sits *at* that granularity, so its median rounds to
        // zero on a one-entity scene — a real number, not a stopped clock.
        let by_name = |name: &str| {
            sim.sequential
                .iter()
                .find(|t| t.name == name)
                .expect("every sequential entry is reported")
                .median_ms
        };
        assert!(by_name("world_hash") > 0.0);
        assert!(by_name("extract") > 0.0);
    }

    #[test]
    fn report_round_trips_through_json() {
        // Reports are artifacts tooling reads back (a committed baseline, an Amdahl split computed
        // off it), so the serialized shape must parse into the same types that wrote it.
        let report = sample_report();
        let text = serde_json::to_string(&report).unwrap();
        let parsed: ProfileReport = serde_json::from_str(&text).unwrap();
        assert_eq!(serde_json::to_string(&parsed).unwrap(), text);
    }

    #[test]
    fn report_shape_is_stable() {
        // The report serializes to a fixed field structure (numbers are not asserted — they are
        // wall-clock measurements). Constructed directly so the test needs no GPU.
        let report = ProfileReport {
            scene: "scenes/main.yaml".to_string(),
            warmup_frames: 5,
            measured_frames: 60,
            quality: None,
            sim: SimProfile {
                systems: vec![SystemTiming {
                    name: "bump".to_string(),
                    median_ms: 0.01,
                    tail: None,
                }],
                sequential: sample_sequential(),
                frame_total_median_ms: 0.02,
                frame_total_tail: None,
                threads: Some(1),
            },
            gpu: GpuProfile {
                available: true,
                timestamps_supported: true,
                passes: vec![PassTiming {
                    name: "scene".to_string(),
                    median_ms: Some(1.5),
                }],
                frame_median_ms: None,
                frame_tail: None,
            },
            transport: None,
            cluster: None,
            local_shadows: None,
            sun_cascades: None,
            decals: None,
            load: None,
            probes: None,
            culling: None,
            skin: None,
            extract: None,
            assembly: None,
            exposure: None,
            checkpoints: None,
            whole_frame: None,
            samples: None,
        };

        let value: serde_json::Value = serde_json::to_value(&report).unwrap();
        // Top-level keys.
        for key in ["scene", "warmup_frames", "measured_frames", "sim", "gpu"] {
            assert!(value.get(key).is_some(), "missing top-level key `{key}`");
        }
        // `None` here serializes to an absent key, not `null` — the shape a committed baseline JSON
        // written before a section existed still has (`stress-*.json` and friends), and the
        // shape a live report without `include_samples` carries for `samples`. `transport` is also
        // this offline driver's real shape: it delivers no frames, so it never measures transport.
        // (`samples` and `cluster`, unlike `transport`, are *not* what `profile_engine` itself
        // produces any more — see `profile_engine_fills_raw_samples_offline` and
        // `profile_engine_fills_the_cluster_section_offline` below for those.)
        for key in [
            "quality",
            "transport",
            "cluster",
            "local_shadows",
            "decals",
            "samples",
        ] {
            assert!(
                value.get(key).is_none(),
                "`None` sections are omitted, not null: `{key}`"
            );
        }
        let reparsed: ProfileReport = serde_json::from_value(value.clone()).unwrap();
        assert!(
            reparsed.quality.is_none()
                && reparsed.transport.is_none()
                && reparsed.cluster.is_none()
                && reparsed.local_shadows.is_none()
                && reparsed.decals.is_none()
                && reparsed.samples.is_none()
        );
        assert_eq!(serde_json::to_value(&reparsed).unwrap(), value);
        // Sim section shape.
        assert!(value["sim"]["frame_total_median_ms"].is_number());
        assert_eq!(value["sim"]["systems"][0]["name"], "bump");
        assert!(value["sim"]["systems"][0]["median_ms"].is_number());
        // Sequential section: the same `{name, median_ms}` shape, in the fixed order.
        for (i, name) in SEQUENTIAL_NAMES.iter().enumerate() {
            assert_eq!(value["sim"]["sequential"][i]["name"], *name);
            assert!(value["sim"]["sequential"][i]["median_ms"].is_number());
        }
        // GPU section shape.
        assert_eq!(value["gpu"]["available"], true);
        assert_eq!(value["gpu"]["timestamps_supported"], true);
        assert_eq!(value["gpu"]["passes"][0]["name"], "scene");
        assert!(value["gpu"]["passes"][0]["median_ms"].is_number());
    }

    #[test]
    fn median_handles_odd_even_and_empty() {
        assert_eq!(median_f64(&mut []), 0.0);
        assert_eq!(median_f64(&mut [3.0, 1.0, 2.0]), 2.0);
        assert_eq!(median_f64(&mut [4.0, 1.0, 3.0, 2.0]), 2.5);
        let mut durs = [
            Duration::from_millis(2),
            Duration::from_millis(1),
            Duration::from_millis(3),
        ];
        assert_eq!(median_ms(&mut durs), 2.0);
    }

    #[test]
    fn profile_driver_reports_a_builder_registered_system() {
        // The driver is parameterized over the engine the caller built. Given a builder-made engine
        // that registered a game system (`bump`), profiling it must surface that system by name — the
        // capability the CLI's built-in-registry path structurally cannot have. GPU is not exercised
        // here (see `profile_engine`'s end-to-end use); this is the sim-side driver unit.
        let mut engine = counter_engine();
        engine.load_inline_scene(SCENE).unwrap();
        let (sim, samples, _) = profile_sim(&mut engine, 4, 1).unwrap();
        let names: Vec<&str> = sim.systems.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, ["path_follow", "bump", "camera_rig"]);
        assert!(sim.frame_total_median_ms >= 0.0);
        assert_eq!(samples.system_names, ["path_follow", "bump", "camera_rig"]);
    }

    #[test]
    fn profile_sim_reports_the_physics_triple_for_a_physics_scene() {
        // The offline driver links no game code, but a scene with a `physics:` block gets the
        // engine-registered write/step/mirror triple, and `budgets/pinned-rtx3090-physics-stress.toml`
        // gates those names — an unnamed row would leave that budget checking nothing.
        let gallery = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/gallery");
        let mut engine = Engine::with_project_root(&gallery);
        let source = std::fs::read_to_string(gallery.join("physics-pile.yaml"))
            .expect("the committed gallery scene reads");
        engine
            .load_inline_scene(&source)
            .expect("the committed gallery scene validates");
        let (sim, _samples, _) = profile_sim(&mut engine, 3, 1).unwrap();
        let names: Vec<&str> = sim.systems.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(
            names,
            [
                "path_follow",
                "pose_blend",
                "motor_lean",
                ludion_physics::WRITE,
                ludion_physics::STEP,
                ludion_physics::MIRROR,
                "camera_rig",
            ]
        );
    }

    const THREE_MANNEQUINS: &str = "format: 1
seed: 1
entities:
  - name: runner
    components:
      Mesh:
        shape:
          assembly: characters/mannequin.assembly.yaml
      Animation:
        clip: run
  - name: jumper
    components:
      Mesh:
        shape:
          assembly: characters/mannequin.assembly.yaml
      Animation:
        clip: jump
  - name: rester
    components:
      Mesh:
        shape:
          assembly: characters/mannequin.assembly.yaml
";

    fn skinned_engine() -> Engine {
        let gallery = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/gallery");
        let mut engine = Engine::with_project_root(&gallery);
        engine
            .load_inline_scene(THREE_MANNEQUINS)
            .expect("the inline skinned scene validates");
        engine
    }

    #[test]
    fn profile_sim_reports_the_skin_section_for_a_skinned_scene() {
        let mut engine = skinned_engine();
        let (_, _, sections) = profile_sim(&mut engine, 3, 1).unwrap();
        let skin = sections
            .skin
            .expect("a scene with skinned instances reports a skin section");
        assert_eq!(skin.sampled_frames, 3);
        assert_eq!(skin.instances_median, 3.0);
        assert_eq!(skin.palettes_sampled_median, 3.0);
        assert_eq!(skin.palettes_reused_median, 0.0);
        assert_eq!(skin.palettes_shared_median, 0.0);
        // 11 joints for each of the two animated mannequins; the rest palette samples none.
        assert_eq!(skin.joints_sampled_median, 22.0);
        assert!(skin.pose_median_ms >= 0.0);
    }

    const ONE_ASSEMBLY: &str = "format: 1
seed: 1
entities:
  - name: figure
    components:
      Mesh:
        shape:
          assembly: voxels/humanoid.assembly.yaml
";

    #[test]
    fn profile_sim_reports_the_assembly_section_for_an_assembly_scene() {
        let gallery = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/gallery");
        let mut engine = Engine::with_project_root(&gallery);
        engine.load_inline_scene(ONE_ASSEMBLY).unwrap();
        let (_, _, sections) = profile_sim(&mut engine, 3, 1).unwrap();
        let assembly = sections
            .assembly
            .expect("a scene with a posed assembly reports an assembly section");
        assert_eq!(assembly.sampled_frames, 3);
        assert_eq!(assembly.instances_median, 1.0);
        assert_eq!(assembly.parts_posed_median, 10.0);
        assert_eq!(assembly.layers_sampled_median, 0.0);
        assert_eq!(assembly.ik_chains_solved_median, 0.0);
        assert_eq!(assembly.ik_ground_casts_median, 0.0);
    }

    #[test]
    fn profile_sim_has_no_assembly_section_without_assemblies() {
        let mut engine = skinned_engine();
        let (_, _, sections) = profile_sim(&mut engine, 3, 1).unwrap();
        assert!(sections.assembly.is_none());
    }

    #[test]
    fn profile_sim_has_no_skin_section_without_skins() {
        let mut engine = counter_engine();
        engine.load_inline_scene(SCENE).unwrap();
        let (_, _, sections) = profile_sim(&mut engine, 3, 1).unwrap();
        assert!(sections.skin.is_none());
    }

    #[test]
    fn profile_sim_reports_every_extract_phase_in_walk_order() {
        let mut engine = skinned_engine();
        let (_, _, sections) = profile_sim(&mut engine, 3, 1).unwrap();
        let extract = sections
            .extract
            .expect("a measured extract reports a phase table");
        assert_eq!(extract.sampled_frames, 3);
        let names: Vec<&str> = extract.phases.iter().map(|p| p.phase.as_str()).collect();
        let expected: Vec<&str> = ExtractPhase::ALL.iter().map(|p| p.name()).collect();
        assert_eq!(names, expected);
        assert_eq!(names.len(), 11);
        assert!(extract.outside_median_ms >= 0.0);
    }

    #[test]
    fn profile_sim_refuses_a_paused_sim_and_times_a_running_one() {
        let mut engine = counter_engine();
        engine.load_inline_scene(SCENE).unwrap();
        profile_sim(&mut engine, 3, 1).expect("a running sim profiles");
        engine.execute(ludion_protocol::Command::SimPause).unwrap();
        for warmup in [1, 0] {
            let Err(error) = profile_sim(&mut engine, 3, warmup) else {
                panic!("a paused sim was profiled after {warmup} warm-up ticks");
            };
            assert_eq!(error.code, code::PROFILE_CAPTURE_CANNOT_CLOSE);
        }
    }

    #[test]
    fn profile_sim_restores_a_callers_extract_observer() {
        #[derive(Clone, Default)]
        struct Counting(Arc<Mutex<u32>>);
        impl ExtractObserver for Counting {
            fn begin(&mut self, _phase: ExtractPhase) {
                *self.0.lock().unwrap() += 1;
            }
            fn end(&mut self, _phase: ExtractPhase) {}
        }
        let mut engine = skinned_engine();
        let counting = Counting::default();
        engine.set_extract_observer(Some(Box::new(counting.clone())));
        let _ = profile_sim(&mut engine, 2, 1).unwrap();
        // It sees the warmup extracts, then sits out the measured ones.
        let after_profile = *counting.0.lock().unwrap();
        let _ = profile_sim(&mut engine, 2, 0).unwrap();
        assert_eq!(*counting.0.lock().unwrap(), after_profile);
        let _ = measure_sequential(&mut engine);
        assert!(
            *counting.0.lock().unwrap() > after_profile,
            "the caller's observer is back"
        );
    }

    #[test]
    fn profile_sim_reports_raw_per_frame_columns_in_measured_order() {
        // The `ProfileSamples` a `--perfetto` export builds a timeline from: frame indices, one
        // column per system, and the frame-total column, all in the order the frames actually ran —
        // proven here by driving a system whose cost strictly increases so the recorded values could
        // not be an artifact of the median passes' internal sorting.
        fn growing(world: &mut World, ctx: &ludion_ecs::SystemCtx) {
            // Busy-work growing geometrically with the tick (base * 4^tick): the last measured
            // frame does ~1024x the first's work, tens of ms against sub-millisecond, a gap that
            // scheduler noise or cold caches on a loaded box cannot invert (a linear ramp could be).
            // An xorshift step (not a running sum) so an opt-level-1 test build can't fold the loop
            // to a closed form; writing the result into the world keeps it from being dead code.
            let spins = 8000u64.saturating_mul(4u64.saturating_pow(ctx.frame.as_u64() as u32));
            let mut x = 0x9E37_79B9_7F4A_7C15u64 ^ ctx.frame.as_u64().wrapping_add(1);
            for _ in 0..spins {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
            }
            for (counter,) in world.query::<(&mut Counter,)>() {
                counter.n = x as i64;
            }
        }
        let mut engine = Engine::builder()
            .components(|reg| reg.register::<Counter>("Counter"))
            .system("growing", growing)
            .build()
            .unwrap();
        engine.load_inline_scene(SCENE).unwrap();

        let (sim, samples, _) = profile_sim(&mut engine, 6, 1).unwrap();

        assert_eq!(samples.frames.len(), 6);
        // Ascending and contiguous: the driver's own tick counter, one tick per measured frame.
        for pair in samples.frames.windows(2) {
            assert_eq!(pair[1], pair[0] + 1);
        }
        assert_eq!(
            samples.system_names,
            ["path_follow", "growing", "camera_rig"]
        );
        assert_eq!(samples.system_ms.len(), 3);
        assert_eq!(samples.system_ms[1].len(), 6);
        assert_eq!(samples.frame_total_ms.len(), 6);
        // The growing system's later columns must exceed its earlier ones — proof the column is the
        // measured order, not resorted (the median computed alongside it may sort its own copy, but
        // must not perturb this one).
        assert!(
            samples.system_ms[1][5] > samples.system_ms[1][0],
            "{:?}",
            samples.system_ms[1]
        );
        assert!(samples.frame_total_ms.iter().all(|ms| *ms >= 0.0));
        // Neither offline column this driver cannot fill: absent, not zero, for every frame.
        assert!(samples.extract_ms.iter().all(Option::is_none));
        assert!(samples.submit_ms.iter().all(Option::is_none));
        // The offline GPU path produces medians only — no per-frame pass columns to carry here.
        assert!(samples.pass_names.is_empty());
        assert!(samples.pass_ms.is_empty());
        assert_eq!(sim.systems[1].name, "growing");
    }

    #[test]
    fn needs_gpu_profile_engine_fills_raw_samples_offline() {
        // The gap this closes: the offline driver used to discard its raw per-frame numbers after
        // taking medians, so `report.samples` was always `None` and `ludion profile --scene ...
        // --perfetto ...` refused for lack of a timeline to build. It no longer does — the driver
        // fills `samples` itself, so a trace export needs no `--attach`.
        let mut engine = counter_engine();
        engine.load_inline_scene(SCENE).unwrap();
        let report = profile_engine(&mut engine, "inline".to_string(), 5, 1).unwrap();

        let samples = report.samples.expect("the offline driver fills samples");
        assert_eq!(samples.frames.len(), 5);
        assert_eq!(samples.system_names, ["path_follow", "bump", "camera_rig"]);
        assert_eq!(samples.system_ms.len(), 3);
        assert_eq!(samples.system_ms[1].len(), 5);
        assert_eq!(samples.frame_total_ms.len(), 5);
        assert_eq!(samples.extract_ms, vec![None; 5]);
        assert_eq!(samples.submit_ms, vec![None; 5]);
        // The offline GPU path never carries a per-frame breakdown, adapter or not.
        assert!(samples.pass_names.is_empty());
        assert!(samples.pass_ms.is_empty());
        // The frame span rides on the same condition the GPU test asserts: timestamps on a backend
        // that proves one queue timeline.
        if report.gpu.timestamps_supported {
            let proved =
                ["Vulkan", "Dx12", "Metal"].contains(&engine.renderer().unwrap().adapter_backend());
            assert_eq!(report.gpu.frame_median_ms.is_some(), proved);
            assert_eq!(report.gpu.frame_tail.is_some(), proved);
        }
        // Still absent: the offline driver delivers no frames, so it never measures transport.
        assert!(report.transport.is_none());
    }

    #[test]
    fn whole_frame_reduces_composites_and_tails() {
        let profile = reduce_whole_frame(
            vec![10, 11, 12, 13],
            vec![1.0, 3.0, 1.0, 0.5],
            vec![1.0, 1.0, 1.0, 0.5],
            vec![1.0, 1.0, 3.0, 4.0],
            FrameSplit::default(),
        );
        // Serial 3, 5, 5, 5 — tied maxima at frames 11..=13; overlapped 2, 4, 3, 4.
        assert_eq!(profile.serial.median_ms, 5.0);
        assert_eq!(profile.serial.tail.max_ms, 5.0);
        assert_eq!(profile.serial.tail.max_frame, 11);
        assert_eq!(profile.serial.tail.p99_ms, 5.0);
        assert_eq!(profile.overlapped.median_ms, 3.5);
        assert_eq!(profile.overlapped.tail.max_ms, 4.0);
        assert_eq!(profile.overlapped.tail.max_frame, 11);
        // Nearest rank: ceil(0.99·4) = 4th smallest.
        assert_eq!(profile.overlapped.tail.p99_ms, 4.0);
        assert_eq!(profile.frames, vec![10, 11, 12, 13]);

        // Timed frames 11 and 13 leave the composites: serial 3, 5 at frames 10, 12.
        let split = FrameSplit {
            timed: vec![false, true, false, true],
            ..FrameSplit::default()
        };
        let profile = reduce_whole_frame(
            vec![10, 11, 12, 13],
            vec![1.0, 3.0, 1.0, 0.5],
            vec![1.0, 1.0, 1.0, 0.5],
            vec![1.0, 1.0, 3.0, 4.0],
            split,
        );
        assert_eq!(profile.serial.tail.max_frame, 12);
        assert_eq!(profile.serial.tail.p99_ms, 5.0);
        assert_eq!(profile.serial.median_ms, 4.0);
        assert_eq!(profile.overlapped.tail.max_ms, 3.0);
        assert_eq!(profile.overlapped.tail.max_frame, 12);
    }

    #[test]
    fn needs_gpu_profile_engine_fills_the_whole_frame() {
        let mut engine = counter_engine();
        engine.load_inline_scene(SCENE).unwrap();
        let options = ProfileOptions {
            whole_frame: true,
            ..ProfileOptions::default()
        };
        let report =
            profile_engine_with(&mut engine, "inline".to_string(), 20, 2, options).unwrap();

        if !report.gpu.available {
            assert!(report.whole_frame.is_none());
            return;
        }
        let whole = report
            .whole_frame
            .expect("an adapter fills the whole frame");
        assert_eq!(whole.frames.len(), 20);
        assert!(whole.frames.windows(2).all(|pair| pair[0] < pair[1]));
        for column in [&whole.tick_ms, &whole.extract_ms, &whole.render_ms] {
            assert_eq!(column.len(), 20);
            assert!(column.iter().all(|ms| ms.is_finite() && *ms >= 0.0));
        }
        for (serial, overlapped) in whole.serial_ms().iter().zip(whole.overlapped_ms()) {
            assert!(*serial >= overlapped);
        }
        assert!(whole.system_names.iter().any(|name| name == "bump"));
        assert_eq!(whole.system_ms.len(), whole.system_names.len());
        for column in whole.system_ms.iter().chain([
            &whole.before_systems_ms,
            &whole.between_systems_ms,
            &whole.after_systems_ms,
        ]) {
            assert_eq!(column.len(), 20);
            assert!(column.iter().all(|ms| ms.is_finite() && *ms >= 0.0));
        }
        let unattributed = whole.unattributed_ms();
        for (f, tick) in whole.tick_ms.iter().enumerate() {
            let systems: f64 = whole.system_ms.iter().map(|row| row[f]).sum();
            assert!(
                (systems + unattributed[f] - tick).abs() < 1e-6,
                "frame {f}: {systems} + {} != {tick}",
                unattributed[f]
            );
        }
        for column in [
            &whole.render_prepare_ms,
            &whole.render_encode_ms,
            &whole.render_queue_submit_ms,
            &whole.render_wait_ms,
        ] {
            assert_eq!(column.len(), 20);
            assert!(column.iter().all(|ms| ms.is_finite() && *ms >= 0.0));
        }
        for f in 0..20 {
            let parts = whole.render_prepare_ms[f]
                + whole.render_encode_ms[f]
                + whole.render_queue_submit_ms[f]
                + whole.render_wait_ms[f];
            assert!(parts <= whole.render_ms[f] + 1e-6, "frame {f}");
        }
        assert!(whole.render_other_ms().iter().all(|ms| *ms >= -1e-6));
        assert_eq!(
            whole.prepare_phase_names.len(),
            ludion_renderer::FramePhase::ALL.len()
        );
        assert_eq!(
            whole.prepare_phase_ms.len(),
            whole.prepare_phase_names.len()
        );
        for row in &whole.prepare_phase_ms {
            assert_eq!(row.len(), 20);
            assert!(row.iter().all(|ms| ms.is_finite() && *ms >= 0.0));
        }
        for f in 0..20 {
            let phases: f64 = whole.prepare_phase_ms.iter().map(|row| row[f]).sum();
            assert!(
                phases <= whole.render_prepare_ms[f] + 1e-3,
                "frame {f}: phases {phases} > prepare {}",
                whole.render_prepare_ms[f]
            );
        }
        // Span timing off by default: no frame writes timestamps, the composites cover every frame.
        assert_eq!(whole.render_gpu_span_ms.len(), 20);
        assert!(whole.render_gpu_span_ms.iter().all(Option::is_none));
        assert_eq!(whole.timed, vec![false; 20]);
        assert_eq!(whole.serial_ms().len(), 20);
        assert_eq!(whole.overlapped_ms().len(), 20);
        assert_eq!(whole.cascade_split, vec![false; 20]);
        assert!(whole.render_pass_names.is_empty());
        assert!(whole.render_sub_pass_names.is_empty());
        assert!(whole.cull_views.is_empty());

        let options = ProfileOptions {
            whole_frame: true,
            whole_frame_gpu_span: true,
        };
        let report =
            profile_engine_with(&mut engine, "inline".to_string(), 20, 2, options).unwrap();
        let whole = report
            .whole_frame
            .expect("an adapter fills the whole frame");
        let expected: Vec<bool> = (0..20).map(|position| position % 2 == 1).collect();
        assert_eq!(whole.timed, expected, "only odd positions write timestamps");
        for (span, timed) in whole.render_gpu_span_ms.iter().zip(&whole.timed) {
            assert!(*timed || span.is_none());
        }
        let untimed: Vec<u64> = whole.frames.iter().step_by(2).copied().collect();
        assert_eq!(whole.untimed_frames(), untimed);
        assert_eq!(whole.serial_ms().len(), 10);
        assert_eq!(whole.overlapped_ms().len(), 10);
        assert!(untimed.contains(&whole.serial.tail.max_frame));
        assert!(untimed.contains(&whole.overlapped.tail.max_frame));
        let worst = whole
            .serial_ms()
            .into_iter()
            .fold(f64::NEG_INFINITY, f64::max);
        assert_eq!(whole.serial.tail.max_ms, worst);
        assert_eq!(whole.cascade_split, vec![false; 20]);
        assert!(whole.render_sub_pass_names.is_empty());
        assert!(whole.cull_views.is_empty());
        assert_eq!(
            whole.render_pass_gpu_ms.len(),
            whole.render_pass_names.len()
        );
        for row in &whole.render_pass_gpu_ms {
            assert_eq!(row.len(), 20);
            for (ms, timed) in row.iter().zip(&whole.timed) {
                assert!(*timed || ms.is_none(), "an untimed frame has no pass time");
            }
        }
    }

    /// A camera, a cube on a plane and a four-cascade sun.
    const CASCADE_SCENE: &str = "format: 1
entities:
  - name: camera
    components:
      Transform:
        translation:
          - 0.0
          - 4.0
          - 10.0
        rotation:
          - -20.0
          - 0.0
          - 0.0
      Camera:
        projection:
          type: perspective
          fov_y_deg: 45.0
  - name: sun
    components:
      Transform:
        translation:
          - 0.0
          - 0.0
          - 0.0
      DirectionalLight:
        direction:
          - 0.3
          - -0.8
          - -0.5
        intensity: 1.0
        cascades: 4
        shadow_distance: 100.0
  - name: ground
    components:
      Transform:
        scale:
          - 30.0
          - 1.0
          - 30.0
      Mesh:
        shape: plane
  - name: cube
    components:
      Transform:
        translation:
          - 0.0
          - 1.0
          - 0.0
      Mesh:
        shape: cube
";

    #[test]
    fn needs_gpu_whole_frame_splits_the_sun_cascades_on_every_second_timed_frame() {
        let mut engine = counter_engine();
        engine.load_inline_scene(CASCADE_SCENE).unwrap();
        let Some(whole) =
            profile_whole_frame(&mut engine, 20, 2, WholeFrameTiming::SpanAndCascades).unwrap()
        else {
            return;
        };
        // Measured frame `i` runs at loop position `i + warmup`; a scheduled frame the timing ring
        // skipped does not split.
        let scheduled: Vec<bool> = (0..20u64).map(|i| (i + 2 + 2) % 4 == 3).collect();
        assert_eq!(whole.cascade_split.len(), 20);
        for (split, scheduled) in whole.cascade_split.iter().zip(&scheduled) {
            assert!(!split || *scheduled, "only a scheduled frame splits");
        }
        for (split, timed) in whole.cascade_split.iter().zip(&whole.timed) {
            assert!(!split || *timed, "a split frame is a timed frame");
        }
        for (name, row) in whole
            .render_sub_pass_names
            .iter()
            .zip(&whole.render_sub_pass_ms)
        {
            for (frame, ms) in row.iter().enumerate() {
                assert!(
                    !whole.cascade_split[frame] || ms.is_some(),
                    "frame {frame}: a split frame has a {name} record time"
                );
            }
        }
        // The composites still read untimed frames only.
        assert_eq!(whole.serial_ms().len(), 10);
        assert_eq!(whole.overlapped_ms().len(), 10);

        let tiles: Vec<String> = (0..4).map(|n| format!("shadow/cascade_{n}")).collect();
        if !whole.render_pass_names.is_empty() {
            for tile in &tiles {
                assert!(whole.render_pass_names.contains(tile), "{tile} is reported");
                assert!(
                    whole.render_sub_pass_names.contains(tile),
                    "{tile} has a record time"
                );
            }
            let row = |name: &str| {
                let at = whole.render_pass_names.iter().position(|n| n == name);
                &whole.render_pass_gpu_ms[at.expect("the pass is reported")]
            };
            for frame in 0..20 {
                if row("shadow")[frame].is_none() {
                    continue;
                }
                assert!(whole.timed[frame]);
                for tile in &tiles {
                    assert_eq!(
                        row(tile)[frame].is_some(),
                        whole.cascade_split[frame],
                        "frame {frame}: {tile} only on split frames"
                    );
                }
            }
            for (name, row) in whole
                .render_sub_pass_names
                .iter()
                .zip(&whole.render_sub_pass_ms)
            {
                for (ms, split) in row.iter().zip(&whole.cascade_split) {
                    assert!(*split || ms.is_none(), "{name}: no record time unsplit");
                }
            }
            assert!(!whole.pass_gpu_ms("shadow", false).is_empty());
            assert!(!whole.pass_gpu_ms("shadow/cascade_0", true).is_empty());
            assert!(whole.pass_gpu_ms("shadow/cascade_0", false).is_empty());
        }

        let names: Vec<&str> = whole.cull_views.iter().map(|v| v.name.as_str()).collect();
        for name in ["camera", "cascade_0", "cascade_1", "cascade_2", "cascade_3"] {
            assert!(names.contains(&name), "cull view {name} in {names:?}");
        }
        for view in &whole.cull_views {
            assert_eq!(view.sampled_frames, CULL_TAIL_FRAMES, "{}", view.name);
            assert_eq!(view.skinned_drawn_median, 0.0);
        }
    }

    #[test]
    fn a_cascade_split_counts_only_when_it_filed_sub_passes() {
        assert!(recorded_cascade_split(true, 4));
        assert!(
            !recorded_cascade_split(true, 0),
            "a skipped frame did not split"
        );
        assert!(!recorded_cascade_split(false, 0));
        assert!(!recorded_cascade_split(false, 4));
    }

    #[test]
    fn needs_gpu_profile_engine_leaves_the_whole_frame_off_by_default() {
        let mut engine = counter_engine();
        engine.load_inline_scene(SCENE).unwrap();
        let report = profile_engine(&mut engine, "inline".to_string(), 20, 2).unwrap();
        assert!(report.whole_frame.is_none());
    }

    /// The report says what its GPU numbers were paid for, and it reads that off the host that was
    /// actually driven — not off a default. Without this, a measurement taken on a machine at `low`
    /// would be indistinguishable from one taken at `full`, which is the whole reason the section
    /// exists.
    #[test]
    fn needs_gpu_profile_engine_reports_the_hosts_own_quality() {
        let mut engine = counter_engine();
        engine.load_inline_scene(SCENE).unwrap();
        engine.set_quality(
            crate::resolve_startup_quality(Some("low"), None).expect("`low` is a preset name"),
        );
        let report = profile_engine(&mut engine, "inline".to_string(), 5, 1).unwrap();

        let quality = report.quality.expect("every capture names its quality");
        assert_eq!(quality.preset, "low");
        assert!(
            !quality.ssao
                && !quality.shafts
                && !quality.dof
                && !quality.gi_dynamic
                && !quality.shadows
        );
        // The axes are the *setting's*, not the build's: a report taken here must be recognizable
        // as not comparable with one taken at `full`.
        assert_eq!(
            quality.ssao_samples,
            ludion_renderer::QualityParams::LOW.ssao_samples,
        );
        assert_eq!(
            quality.shadow_map_size,
            ludion_renderer::QualityParams::LOW.shadow_map_size,
        );
        assert_ne!(
            quality.shadow_map_size,
            ludion_renderer::QualityParams::FULL.shadow_map_size,
            "the sun's map is a modulated axis too, so a cheap preset must not report the ceiling",
        );
        assert_eq!(
            quality.local_shadow_atlas_size,
            ludion_renderer::QualityParams::LOW.local_shadow_atlas_size,
        );
        assert_eq!(
            quality.sun_cascades,
            ludion_renderer::QualityParams::LOW.sun_cascades,
        );
        assert_eq!(
            quality.anti_aliasing, "off",
            "a host that set no AA draws without it"
        );
    }

    /// The report names the anti-aliasing mode the host resolved, so an SMAA capture is never
    /// mistaken for an `off` one.
    #[test]
    fn needs_gpu_profile_engine_reports_the_hosts_anti_aliasing() {
        let mut engine = counter_engine();
        engine.load_inline_scene(SCENE).unwrap();
        engine.set_anti_aliasing(crate::AntiAliasing::Smaa);
        let report = profile_engine(&mut engine, "inline".to_string(), 5, 1).unwrap();
        assert_eq!(report.quality.unwrap().anti_aliasing, "smaa");
    }

    /// The `sun_cascades` panel is the frame's own fit, pure CPU: it needs the engine's scene
    /// extraction and the quality, not an adapter.
    fn sun_cascade_panel(scene: &str, preset: &str) -> SunCascadeProfile {
        let mut engine = counter_engine();
        engine.load_inline_scene(scene).unwrap();
        engine.set_quality(
            crate::resolve_startup_quality(Some(preset), None).expect("a preset name"),
        );
        profile_sun_cascades(&mut engine).unwrap()
    }

    #[test]
    fn the_sun_cascades_panel_reports_the_fit_at_each_quality() {
        let scene = include_str!("../tests/fixtures/sun-cascades.yaml");

        let full = sun_cascade_panel(scene, "full");
        assert_eq!((full.authored, full.count, full.tile_edge), (4, 4, 2048));
        assert_eq!(full.cascades.len(), 4);
        assert!(full.cascades.windows(2).all(|p| p[0].far == p[1].near));
        assert!(
            full.cascades
                .iter()
                .all(|c| c.far > c.near && c.texel > 0.0)
        );
        assert!(full.cascades.iter().all(|c| c.casters >= 1), "{full:?}");

        let medium = sun_cascade_panel(scene, "medium");
        assert_eq!((medium.authored, medium.count), (4, 2));
        assert_eq!(medium.cascades.len(), 2);

        // `low` masks shadows: nothing fits, and the panel says what the sun asked for.
        let low = sun_cascade_panel(scene, "low");
        assert_eq!((low.authored, low.count, low.tile_edge), (4, 0, 0));
        assert!(low.cascades.is_empty());
    }

    #[test]
    fn the_sun_cascades_panel_is_zero_without_a_cascaded_sun() {
        let panel = sun_cascade_panel(SCENE, "full");
        assert_eq!((panel.authored, panel.count, panel.tile_edge), (0, 0, 0));
        assert!(panel.cascades.is_empty());
    }

    /// The `decals` panel counts the fixture's one multiply decal and its one draw; a scene without a
    /// decal has no panel. It needs no adapter, like the cascade panel.
    #[test]
    fn the_decals_panel_counts_the_fixture_and_is_absent_without_a_decal() {
        let mut engine = counter_engine();
        engine
            .load_inline_scene(include_str!("../tests/fixtures/decals.yaml"))
            .unwrap();
        let panel = profile_decals(&mut engine)
            .unwrap()
            .expect("a scene with a decal has the panel");
        assert_eq!(
            panel,
            DecalProfile {
                alpha: 0,
                multiply: 1,
                add: 0,
                coat: 0,
                draws: 1,
                receiver_meshes: 0,
            }
        );

        let mut empty = counter_engine();
        empty.load_inline_scene(SCENE).unwrap();
        assert_eq!(profile_decals(&mut empty).unwrap(), None);
    }

    /// The `local_shadows` panel is the frame's own plan: the fixture's shadowed spot (35°, one view)
    /// and shadowed point light (six cube faces) are both in view, so seven views and nothing
    /// skipped — and the `local_shadow` pass shows up in the GPU timings when there is an adapter.
    #[test]
    fn needs_gpu_profile_engine_fills_the_local_shadows_panel() {
        let mut engine = counter_engine();
        engine
            .load_inline_scene(include_str!("../tests/fixtures/local-shadows.yaml"))
            .unwrap();
        engine.set_quality(
            crate::resolve_startup_quality(Some("full"), None).expect("`full` is a preset name"),
        );
        let report = profile_engine(&mut engine, "inline".to_string(), 5, 1).unwrap();

        let panel = report
            .local_shadows
            .expect("the offline driver fills the local_shadows panel");
        assert_eq!(
            (panel.requested, panel.granted, panel.skipped, panel.views),
            (2, 2, 0, 7)
        );
        assert_eq!(panel.atlas_edge, 4096);
        assert_eq!(report.quality.unwrap().local_shadow_atlas_size, 4096);
        if report.gpu.available {
            let pass = report
                .gpu
                .passes
                .iter()
                .find(|p| p.name == "local_shadow")
                .expect("a frame that grants a view times the local_shadow pass");
            assert!(pass.median_ms.is_some());
        }
    }

    /// A view's per-level medians come from the frames that drew a chain; a view that never did
    /// reports none.
    #[test]
    fn reduce_culling_reports_per_level_medians_only_for_chained_frames() {
        let count = |name: &str, levels: &[u32]| CullViewCount {
            name: name.to_string(),
            instances: 10,
            drawn: levels.iter().sum(),
            levels_drawn: if levels.len() > 1 {
                levels.to_vec()
            } else {
                Vec::new()
            },
            skinned_drawn: 0,
        };
        let samples = vec![
            vec![count("camera", &[6, 2, 1]), count("sun", &[9])],
            vec![count("camera", &[4, 4, 1]), count("sun", &[9])],
            vec![count("camera", &[5, 3, 1]), count("sun", &[9])],
        ];
        let culling = reduce_culling(&samples, 0).unwrap();
        assert_eq!(culling.views[0].levels_drawn_median, vec![5.0, 3.0, 1.0]);
        assert_eq!(culling.views[0].drawn_median, 9.0);
        assert!(culling.views[1].levels_drawn_median.is_empty());
    }

    #[test]
    fn lod_radius_profiles_reduce_radii_and_fall_back_to_the_asset_index() {
        let radii = [
            LodRadii {
                asset: 0,
                skinned: true,
                radii: vec![3.0, 1.0, 2.0],
            },
            LodRadii {
                asset: 4,
                skinned: false,
                radii: vec![0.5],
            },
        ];
        let named = lod_radius_profiles(&radii, |i| (i == 0).then(|| "meshes/a.mesh.yaml".into()));
        assert_eq!(named[0].mesh, "meshes/a.mesh.yaml");
        assert!(named[0].skinned);
        assert_eq!(
            (
                named[0].instances,
                named[0].radius_min,
                named[0].radius_median
            ),
            (3, 1.0, 2.0)
        );
        assert_eq!(named[0].radius_max, 3.0);
        assert_eq!(named[1].mesh, "mesh_assets[4]");
        assert_eq!((named[1].radius_min, named[1].radius_max), (0.5, 0.5));
    }

    /// The offline driver reports the LOD radius of a skinned chained scene's asset.
    #[test]
    fn needs_gpu_profile_engine_reports_lod_radii_for_a_skinned_chain() {
        let path =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/gallery/lod-hall.yaml");
        let mut engine = Engine::with_project_root(path.parent().unwrap());
        engine.observe_load();
        engine
            .load_inline_scene(&std::fs::read_to_string(&path).unwrap())
            .unwrap();
        let report = profile_engine(&mut engine, "lod-hall".to_string(), 2, 0).unwrap();
        if !report.gpu.available {
            return;
        }
        let culling = report.culling.expect("a mesh scene with culling on");
        assert_eq!(culling.lod_radii.len(), 1, "{:?}", culling.lod_radii);
        let entry = &culling.lod_radii[0];
        assert_eq!(entry.mesh, "meshes/lod/skin-mannequin.mesh.yaml");
        assert!(entry.skinned);
        assert_eq!(entry.instances, 500);
        assert!(0.0 < entry.radius_min);
        assert!(entry.radius_min <= entry.radius_median);
        assert!(entry.radius_median <= entry.radius_max);
    }

    /// The offline driver fills `culling` for a mesh scene — the camera tests no more than it draws
    /// from — and the same engine with culling off reports none.
    #[test]
    fn needs_gpu_profile_engine_fills_the_exposure_section() {
        let gallery = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/gallery");
        let mut engine = Engine::with_project_root(&gallery);
        engine
            .load_inline_scene(
                &std::fs::read_to_string(gallery.join("post-metered-exposure.yaml")).unwrap(),
            )
            .unwrap();
        let report = profile_engine(&mut engine, "metered".to_string(), 4, 1).unwrap();
        if !report.gpu.available {
            return;
        }
        let exposure = report
            .exposure
            .expect("a metered scene reports its verdict");
        assert!(exposure.sampled_frames > 0);
        assert!(exposure.correction_ev_median.is_finite());
        assert!(exposure.mean_log2_median.is_finite());

        let mut manual = Engine::with_project_root(&gallery);
        manual
            .load_inline_scene(&std::fs::read_to_string(gallery.join("meshes.yaml")).unwrap())
            .unwrap();
        let report = profile_engine(&mut manual, "meshes".to_string(), 3, 1).unwrap();
        assert!(
            report.exposure.is_none(),
            "a manual-exposure scene has nothing to meter"
        );
    }

    #[test]
    fn needs_gpu_profile_engine_fills_the_culling_section() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/gallery/meshes.yaml");
        let mut engine = Engine::with_project_root(path.parent().unwrap());
        engine.observe_load();
        engine
            .load_inline_scene(&std::fs::read_to_string(&path).unwrap())
            .unwrap();
        let report = profile_engine(&mut engine, "meshes".to_string(), 3, 1).unwrap();
        if !report.gpu.available {
            return;
        }
        let culling = report.culling.expect("a mesh scene with culling on");
        assert!(culling.sampled_frames >= 1);
        let camera = &culling.views[0];
        assert_eq!(camera.name, "camera");
        assert!(camera.instances_median > 0.0);
        assert!(camera.drawn_median <= camera.instances_median);

        engine.set_frustum_culling(false);
        let report = profile_engine(&mut engine, "meshes".to_string(), 3, 1).unwrap();
        assert!(report.culling.is_none());
    }

    /// A quality that masks shadows draws none: the panel still counts what the camera sees, and
    /// reports that none of it was granted.
    #[test]
    fn needs_gpu_profile_engine_local_shadows_panel_is_empty_at_low() {
        let mut engine = counter_engine();
        engine
            .load_inline_scene(include_str!("../tests/fixtures/local-shadows.yaml"))
            .unwrap();
        engine.set_quality(
            crate::resolve_startup_quality(Some("low"), None).expect("`low` is a preset name"),
        );
        let report = profile_engine(&mut engine, "inline".to_string(), 5, 1).unwrap();

        let panel = report.local_shadows.unwrap();
        assert_eq!(panel.requested, 2);
        assert_eq!(panel.granted, 0);
        assert_eq!(panel.skipped, panel.requested);
        assert_eq!((panel.views, panel.atlas_edge), (0, 0));
        assert!(report.gpu.passes.iter().all(|p| p.name != "local_shadow"));
    }

    #[test]
    fn needs_gpu_profile_engine_local_shadows_panel_is_zero_for_an_empty_scene() {
        let mut engine = counter_engine();
        engine.load_inline_scene(SCENE).unwrap();
        let report = profile_engine(&mut engine, "inline".to_string(), 5, 1).unwrap();
        let panel = report.local_shadows.unwrap();
        assert_eq!(
            (
                panel.requested,
                panel.granted,
                panel.skipped,
                panel.views,
                panel.atlas_edge
            ),
            (0, 0, 0, 0, 0)
        );
    }

    #[test]
    fn needs_gpu_profile_engine_fills_the_cluster_section_offline() {
        // The mirror image of `transport`: the section only the *offline* driver can take, because
        // only it owns its own frame loop. It also needs no adapter — the binning is pure CPU
        // arithmetic over the extracted scene — so this runs identically on a headless host, which
        // no other GPU-adjacent number in the report does.
        let mut engine = counter_engine();
        engine.load_inline_scene(SCENE).unwrap();
        let report = profile_engine(&mut engine, "inline".to_string(), 5, 1).unwrap();

        let cluster = report
            .cluster
            .expect("the offline driver fills the cluster section");
        assert!(cluster.build_median_ms >= 0.0);
        // A scene with no `PointLight` bins nothing, over a grid whose cell count is a compile-time
        // constant — so the empty case is fully determined, and asserting it pins that an empty
        // scene reports "no lights" rather than the one padding element the buffers carry.
        assert_eq!(cluster.lights, 0);
        assert_eq!(cluster.occupied_cells, 0);
        assert_eq!(cluster.total_refs, 0);
        assert_eq!(cluster.max_list_len, 0);
        assert_eq!(cluster.mean_list_len, 0.0);
        assert!(cluster.cells > 0, "the grid always has cells");
    }

    /// The clustered-forward CPU build, measured **in context** — on a committed scene rather than
    /// on a synthetic light set (`Plan/clustered-forward.md` wave 2).
    ///
    /// `ludion-renderer`'s own `cluster_build_cost_at_the_stress_population` times a hand-built
    /// 500-light array, which is the right unit test and the wrong calibration: it cannot see what
    /// [`Engine::extract_render_scene`] really hands the renderer for
    /// `examples/gallery/lights-stress.yaml` — the actual positions, the actual camera, the actual
    /// [`PROFILE_SIZE`] extent. This closes that gap, and its output is where
    /// `budgets/pinned-rtx3090-lights-stress.toml`'s calibration prose gets both its numbers: the
    /// build's wall cost (decision 3's GPU-compute-build trigger is a measured 0.3 ms at this
    /// population) and the occupancy panel (the deferred tightening work's trigger is list bloat
    /// that measures on the `scene` pass).
    ///
    /// No GPU is touched — the cluster build is pure CPU arithmetic over the extracted scene, which
    /// is exactly why it can be measured independently of the pass it feeds. `#[ignore]`d for the
    /// same reason its renderer-side sibling is: a wall-clock assertion in the default lane is a
    /// flake waiting to happen.
    ///
    /// ```text
    /// cargo test --release -p ludion-engine --lib cluster_build_cost -- --ignored --nocapture
    /// ```
    // Sanctioned wall-clock site: this module is the crate's one measurement home (see the module
    // docs), and this measures a pure function of an already-extracted scene.
    #[allow(clippy::disallowed_methods)]
    #[test]
    #[ignore = "a timing measurement, not a gate — run with --release --ignored --nocapture"]
    fn cluster_build_cost_on_committed_scenes() {
        // The stress scene first, then the three-light scene the sibling budget is calibrated on: a
        // build cost that is not near-zero on the latter would mean the per-frame *fixed* work grew,
        // which is a different regression from the per-light work growing.
        for scene in ["lights-stress.yaml", "lights.yaml"] {
            let path = Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../examples/gallery")
                .join(scene);
            let mut engine =
                Engine::with_project_root(path.parent().expect("a scene has a parent"));
            let source = std::fs::read_to_string(&path).expect("the committed gallery scene reads");
            engine
                .load_inline_scene(&source)
                .expect("the committed gallery scene validates");
            let (width, height) = PROFILE_SIZE;
            let render_scene = engine
                .extract_render_scene(width, height)
                .expect("the committed gallery scene extracts");

            // One warm-up, then a run long enough that the clock's resolution is not the measurement.
            let mut stats = ludion_renderer::cluster_stats(&render_scene, PROFILE_SIZE);
            const RUNS: u32 = 200;
            let start = Instant::now();
            for _ in 0..RUNS {
                stats = ludion_renderer::cluster_stats(&render_scene, PROFILE_SIZE);
            }
            let per_build = start.elapsed().as_secs_f64() * 1_000.0 / f64::from(RUNS);

            println!(
                "{scene} @ {width}x{height}\n  \
                 cluster build {per_build:.4} ms for {} lights\n  \
                 refs {} | occupied {}/{} cells | max list {} | mean list (occupied) {:.2}",
                stats.lights,
                stats.total_refs,
                stats.occupied_cells,
                stats.cells,
                stats.max_list_len,
                stats.mean_list_len,
            );
        }
    }

    /// The particle share of `extract`, measured **in context** — on the committed stress scene
    /// rather than a synthetic emitter list (`Plan/particles-engine-and-editor.md` decision 9).
    ///
    /// Three scenes read as one comparison: the stress population, the three-emitter reference scene
    /// the sibling budget line would be sanity-checked against, and a no-particle baseline so the
    /// *particle share* of extract is the difference between the stress number and the baseline
    /// rather than the whole extract cost (extract also walks every mesh, light, and sprite in the
    /// scene). Each scene is read twice, on one thread and at `par::threads()`: the trigger this
    /// feeds — `ludion_core::par` over the emitter list — is built, so the pair is the sequential
    /// cost against the parallel one. The second trigger, a stateless vertex-shader evaluation, is
    /// not built; it waits on the parallel reading passing 1 ms at the stress population.
    ///
    /// ```text
    /// cargo test --release -p ludion-engine --lib particle_extract_cost -- --ignored --nocapture
    /// ```
    // Sanctioned wall-clock site: this module is the crate's one measurement home (see the module
    // docs), and this measures a pure function of an engine's own state (extract touches no wall
    // clock itself; the wrapping `Instant` pair is the sanctioned span).
    #[allow(clippy::disallowed_methods)]
    #[test]
    #[ignore = "a timing measurement, not a gate — run with --release --ignored --nocapture"]
    fn particle_extract_cost_on_the_stress_scene() {
        for scene in ["particles-stress.yaml", "particles.yaml", "lights.yaml"] {
            let path = Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../examples/gallery")
                .join(scene);
            let mut engine =
                Engine::with_project_root(path.parent().expect("a scene has a parent"));
            let source = std::fs::read_to_string(&path).expect("the committed gallery scene reads");
            engine
                .load_inline_scene(&source)
                .expect("the committed gallery scene validates");
            let (width, height) = PROFILE_SIZE;

            // One warm-up, then a run long enough that the clock's resolution is not the measurement.
            const RUNS: u32 = 200;
            for threads in [1, par::threads()] {
                let (per_extract, particles) = par::with_threads(threads, || {
                    let mut render_scene = engine
                        .extract_render_scene(width, height)
                        .expect("the committed gallery scene extracts");
                    let start = Instant::now();
                    for _ in 0..RUNS {
                        render_scene = engine
                            .extract_render_scene(width, height)
                            .expect("the committed gallery scene extracts");
                    }
                    (
                        start.elapsed().as_secs_f64() * 1_000.0 / f64::from(RUNS),
                        render_scene.particles.len(),
                    )
                });
                println!(
                    "{scene} @ {width}x{height}\n  extract {per_extract:.4} ms @ {threads} threads | {particles} particles",
                );
            }
        }
    }

    #[test]
    fn warmup_for_clamps() {
        assert_eq!(warmup_for(0), 1);
        assert_eq!(warmup_for(4), 1);
        assert_eq!(warmup_for(60), 15);
        assert_eq!(warmup_for(10_000), 30);
    }

    fn sample_report() -> ProfileReport {
        ProfileReport {
            scene: "scenes/main.yaml".to_string(),
            warmup_frames: 5,
            measured_frames: 60,
            quality: None,
            sim: SimProfile {
                systems: vec![SystemTiming {
                    name: "bump".to_string(),
                    median_ms: 0.40,
                    tail: None,
                }],
                sequential: sample_sequential(),
                frame_total_median_ms: 0.50,
                frame_total_tail: None,
                threads: Some(1),
            },
            gpu: GpuProfile {
                available: true,
                timestamps_supported: true,
                passes: vec![PassTiming {
                    name: "scene".to_string(),
                    median_ms: Some(3.0),
                }],
                frame_median_ms: None,
                frame_tail: None,
            },
            transport: None,
            cluster: None,
            local_shadows: None,
            sun_cascades: None,
            decals: None,
            load: None,
            probes: None,
            culling: None,
            skin: None,
            extract: None,
            assembly: None,
            exposure: None,
            checkpoints: None,
            whole_frame: None,
            samples: None,
        }
    }

    /// A report carrying a cluster section: one build measured at 0.2 ms over a lightly-occupied
    /// grid. Kept beside [`sample_report`] (which has none) so the budget tests can exercise both
    /// halves of the skip rule.
    fn clustered_report(build_median_ms: f64) -> ProfileReport {
        ProfileReport {
            cluster: Some(ClusterProfile {
                build_median_ms,
                lights: 500,
                cells: 2304,
                occupied_cells: 794,
                total_refs: 17_121,
                max_list_len: 74,
                mean_list_len: 21.56,
            }),
            ..sample_report()
        }
    }

    /// A report carrying a load section with the given total and nothing else measured. Beside
    /// [`sample_report`] (which has none) so the budget tests can exercise both halves of `L4025`.
    fn loaded_report(total_ms: f64) -> ProfileReport {
        ProfileReport {
            load: Some(LoadProfile {
                scene_ms: 0.0,
                docs_ms: 0.0,
                mesh_ms: 0.0,
                texture_ms: 0.0,
                other_ms: 0.0,
                gpu_upload_ms: None,
                first_frame_ms: None,
                voxelize_ms: None,
                renderer_init_ms: None,
                gi_bake_ms: None,
                probe_bake_ms: None,
                total_ms,
                assets: Vec::new(),
            }),
            ..sample_report()
        }
    }

    /// A report whose GPU section ran the *pyramid* bloom chain: the shared bright-pass plus the ten
    /// pyramid passes, each 0.01 ms, and no Gaussian blurs. Total bloom cost: 0.11 ms.
    fn pyramid_report() -> ProfileReport {
        let mut report = sample_report();
        let mut bloom = vec!["bloom_threshold".to_string()];
        bloom.extend((1..=5).map(|i| format!("bloom_down_{i}")));
        bloom.extend((0..=4).map(|i| format!("bloom_up_{i}")));
        report
            .gpu
            .passes
            .extend(bloom.into_iter().map(|name| PassTiming {
                name,
                median_ms: Some(0.01),
            }));
        report
    }

    #[test]
    fn tiny_budget_reports_every_over_budget_line() {
        let budget = Budget {
            frame_total_ms: Some(0.001),
            systems: BTreeMap::from([("bump".to_string(), 0.001)]),
            passes: BTreeMap::from([("scene".to_string(), 0.001)]),
            ..Budget::default()
        };
        let over = check_budget(&sample_report(), &budget);
        assert_eq!(
            over.len(),
            3,
            "frame total, one system, and one pass all exceed"
        );
        assert!(over.iter().all(|d| d.code == code::BUDGET_EXCEEDED));
    }

    #[test]
    fn generous_budget_passes() {
        let budget = Budget {
            frame_total_ms: Some(100.0),
            systems: BTreeMap::from([("bump".to_string(), 100.0)]),
            passes: BTreeMap::from([("scene".to_string(), 100.0)]),
            ..Budget::default()
        };
        assert!(check_budget(&sample_report(), &budget).is_empty());
    }

    #[test]
    fn a_budgeted_pass_reading_exactly_zero_is_l4019() {
        let mut report = sample_report();
        report.gpu.passes[0].median_ms = Some(0.0);
        let budget = Budget {
            passes: BTreeMap::from([("scene".to_string(), 100.0)]),
            ..Budget::default()
        };
        let over = check_budget(&report, &budget);
        assert_eq!(over.len(), 1, "{over:?}");
        assert_eq!(over[0].code, code::BUDGET_GPU_UNMEASURED);
    }

    #[test]
    fn producible_but_unmeasured_pass_is_not_a_violation() {
        // `overlay` (UI-only) and `shadow` (sun-only) are real frame-graph pass names — both absent
        // from `sample_report`'s single-pass GPU section, but producible, so they stay quiet. `shadow`
        // proves a sunless budget scene can carry a `[passes] shadow` line without an L4006.
        let budget = Budget {
            frame_total_ms: None,
            systems: BTreeMap::new(),
            passes: BTreeMap::from([("overlay".to_string(), 0.0), ("shadow".to_string(), 0.0)]),
            ..Budget::default()
        };
        assert!(check_budget(&sample_report(), &budget).is_empty());
    }

    #[test]
    fn gpu_lines_with_no_gpu_measurement_are_l4019() {
        let no_adapter = |mut report: ProfileReport| {
            report.gpu = GpuProfile {
                available: false,
                timestamps_supported: false,
                passes: Vec::new(),
                frame_median_ms: None,
                frame_tail: None,
            };
            report
        };
        let no_timestamps = |mut report: ProfileReport| {
            report.gpu.timestamps_supported = false;
            report.gpu.passes[0].median_ms = None;
            report
        };
        let budgets = [
            Budget {
                passes: BTreeMap::from([("scene".to_string(), 100.0)]),
                ..Budget::default()
            },
            Budget {
                post_groups: BTreeMap::from([("bloom".to_string(), 100.0)]),
                ..Budget::default()
            },
            Budget {
                post_total_ms: Some(100.0),
                ..Budget::default()
            },
        ];
        for budget in &budgets {
            for report in [no_adapter(sample_report()), no_timestamps(sample_report())] {
                let over = check_budget(&report, budget);
                assert_eq!(over.len(), 1, "{over:?}");
                assert_eq!(over[0].code, code::BUDGET_GPU_UNMEASURED);
            }
        }
        // A CPU-only budget does not care whether a GPU was there.
        let cpu_only = Budget {
            frame_total_ms: Some(100.0),
            ..Budget::default()
        };
        assert!(check_budget(&no_adapter(sample_report()), &cpu_only).is_empty());
    }

    #[test]
    fn load_total_under_the_ceiling_passes() {
        let budget = Budget {
            load_total_ms: Some(5000.0),
            ..Budget::default()
        };
        assert!(check_budget(&loaded_report(4999.0), &budget).is_empty());
    }

    #[test]
    fn load_total_over_the_ceiling_is_l4005() {
        let budget = Budget {
            load_total_ms: Some(5000.0),
            ..Budget::default()
        };
        let over = check_budget(&loaded_report(7123.4), &budget);
        assert_eq!(over.len(), 1, "{over:?}");
        assert_eq!(over[0].code, code::BUDGET_EXCEEDED);
        assert!(
            over[0].message.contains("load total"),
            "{}",
            over[0].message
        );
        assert!(
            over[0].message.contains("single run"),
            "{}",
            over[0].message
        );
    }

    #[test]
    fn load_line_against_a_report_with_no_load_is_l4025() {
        let budget = Budget {
            load_total_ms: Some(5000.0),
            ..Budget::default()
        };
        let over = check_budget(&sample_report(), &budget);
        assert_eq!(over.len(), 1, "{over:?}");
        assert_eq!(over[0].code, code::BUDGET_LOAD_UNMEASURED);
    }

    /// [`sample_report`] plus a whole-frame section over frames 1..=100: tick 1.0, extract 0.5 and
    /// `render(frame)` ms.
    fn whole_frame_report(render: impl Fn(u64) -> f64) -> ProfileReport {
        let frames: Vec<u64> = (1..=100).collect();
        let render_ms = frames.iter().map(|&frame| render(frame)).collect();
        ProfileReport {
            whole_frame: Some(reduce_whole_frame(
                frames,
                vec![1.0; 100],
                vec![0.5; 100],
                render_ms,
                FrameSplit::default(),
            )),
            ..sample_report()
        }
    }

    fn whole_frame_budget(limit: f64) -> Budget {
        Budget {
            whole_frame_p99_ms: Some(limit),
            ..Budget::default()
        }
    }

    #[test]
    fn whole_frame_p99_over_the_ceiling_is_l4005_naming_the_worst_frame() {
        let report = whole_frame_report(|frame| if frame.is_multiple_of(50) { 30.0 } else { 2.0 });
        let over = check_budget(&report, &whole_frame_budget(16.7));
        assert_eq!(over.len(), 1, "{over:?}");
        assert_eq!(over[0].code, code::BUDGET_EXCEEDED);
        for needle in ["whole frame", "p99", "at frame 50"] {
            assert!(over[0].message.contains(needle), "{}", over[0].message);
        }
    }

    #[test]
    fn whole_frame_p99_under_the_ceiling_passes() {
        let report = whole_frame_report(|_| 2.0);
        assert!(check_budget(&report, &whole_frame_budget(16.7)).is_empty());
    }

    /// Checks `report` against a whole-frame budget and returns its one `L4036` message.
    fn whole_frame_unmeasured_message(report: &ProfileReport) -> String {
        let over = check_budget(report, &whole_frame_budget(16.7));
        assert_eq!(over.len(), 1, "{over:?}");
        assert_eq!(over[0].code, code::BUDGET_WHOLE_FRAME_UNMEASURED);
        over[0].message.clone()
    }

    #[test]
    fn whole_frame_line_against_a_live_capture_is_l4036_naming_live() {
        let message = whole_frame_unmeasured_message(&sample_report());
        assert!(message.contains("live capture"), "{message}");
        assert!(check_budget(&sample_report(), &Budget::default()).is_empty());
    }

    #[test]
    fn whole_frame_line_against_a_replay_profile_is_l4036_naming_replay() {
        let mut replay = sample_report();
        replay.sim.frame_total_tail = Some(TimingTail {
            max_ms: 0.9,
            max_frame: 7,
            p99_ms: 0.8,
        });
        let message = whole_frame_unmeasured_message(&replay);
        assert!(message.contains("--profile-replay"), "{message}");
    }

    #[test]
    fn whole_frame_line_against_an_adapterless_run_is_l4036_naming_the_adapter() {
        let mut adapterless = clustered_report(0.2);
        adapterless.gpu.available = false;
        let message = whole_frame_unmeasured_message(&adapterless);
        assert!(message.contains("no GPU adapter"), "{message}");
    }

    #[test]
    fn whole_frame_line_against_an_unrequested_run_is_l4036_naming_the_flag() {
        let message = whole_frame_unmeasured_message(&clustered_report(0.2));
        assert!(message.contains("--whole-frame"), "{message}");
    }

    #[test]
    fn whole_frame_p99_parses_from_toml() {
        let budget: Budget = toml::from_str("whole_frame_p99_ms = 16.7").expect("parses");
        assert_eq!(budget.whole_frame_p99_ms, Some(16.7));
    }

    /// Sleeps 25 ms on every frame whose index is a multiple of 50. A sleep is a lower bound, so
    /// the slow frames are always slow.
    // Sanctioned wall-clock site: a test system that only waits.
    #[allow(clippy::disallowed_methods)]
    fn slow_every_50(_world: &mut World, ctx: &ludion_ecs::SystemCtx) {
        if ctx.frame.as_u64().is_multiple_of(50) {
            std::thread::sleep(Duration::from_millis(25));
        }
    }

    #[test]
    fn needs_gpu_whole_frame_budget_catches_a_slow_frame_every_50() {
        let mut slow = counter_builder()
            .system("slow_every_50", slow_every_50)
            .build()
            .unwrap();
        slow.load_inline_scene(SCENE).unwrap();
        let options = ProfileOptions {
            whole_frame: true,
            ..ProfileOptions::default()
        };
        let report = profile_engine_with(&mut slow, "inline".to_string(), 100, 5, options).unwrap();
        let over = check_budget(&report, &whole_frame_budget(16.7));
        assert_eq!(over.len(), 1, "{over:?}");
        if !report.gpu.available {
            assert_eq!(over[0].code, code::BUDGET_WHOLE_FRAME_UNMEASURED);
            return;
        }
        assert_eq!(over[0].code, code::BUDGET_EXCEEDED, "{}", over[0].message);

        let mut plain = counter_engine();
        plain.load_inline_scene(SCENE).unwrap();
        let report =
            profile_engine_with(&mut plain, "inline".to_string(), 100, 5, options).unwrap();
        let over = check_budget(&report, &whole_frame_budget(1000.0));
        assert!(over.is_empty(), "{over:?}");
    }

    #[test]
    fn budget_without_a_load_line_ignores_a_report_with_no_load() {
        let budget = Budget {
            frame_total_ms: Some(100.0),
            ..Budget::default()
        };
        assert!(check_budget(&sample_report(), &budget).is_empty());
    }

    #[test]
    fn load_total_ms_parses_from_toml() {
        let budget: Budget = toml::from_str("load_total_ms = 5000.0\n").expect("parses");
        assert_eq!(budget.load_total_ms, Some(5000.0));
    }

    /// Every committed profile budget (`budgets/*.toml`, `games/*/budgets/*.toml`) parses under
    /// `deny_unknown_fields` and names only producible passes and groups, so a pass rename fails
    /// here on every push rather than on the next pinned-box run. The `image-stats-*` and `reflection-parity-*` files are a
    /// different schema.
    #[test]
    fn committed_budget_files_parse_and_name_producible_keys() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let mut dirs = vec![root.join("budgets")];
        for game in std::fs::read_dir(root.join("games")).expect("games/ exists") {
            dirs.push(game.expect("readable entry").path().join("budgets"));
        }
        let mut files = Vec::new();
        for dir in dirs.iter().filter(|dir| dir.is_dir()) {
            for entry in std::fs::read_dir(dir).expect("readable budgets dir") {
                let path = entry.expect("readable entry").path();
                let is_budget = path.extension().is_some_and(|ext| ext == "toml")
                    && !path.file_name().is_some_and(|name| {
                        let name = name.to_string_lossy();
                        name.starts_with("image-stats")
                            || name.starts_with("reflection-parity")
                            // Own schema, read by `tests/checkpoint_bench.rs`.
                            || name.starts_with("checkpoints-")
                    });
                if is_budget {
                    files.push(path);
                }
            }
        }
        assert!(files.len() >= 10, "found only {files:?} — wrong root?");
        for path in files {
            let budget = load_budget(&path).unwrap_or_else(|d| panic!("{}: {d}", path.display()));
            let text = std::fs::read_to_string(&path).expect("readable budget file");
            for (key, read) in [
                ("threads", budget.threads.is_some()),
                ("quality", budget.quality.is_some()),
            ] {
                if text.lines().any(|line| line.trim().starts_with(key)) {
                    assert!(
                        read,
                        "{}: `{key}` is read as a system or pass name; the key must sit above the first table",
                        path.display()
                    );
                }
            }
            // Every producible name measured near zero: only an unknown key can produce a diagnostic.
            let mut report = loaded_report(0.0);
            report.gpu.passes = KNOWN_PASS_NAMES
                .iter()
                .map(|name| PassTiming {
                    name: (*name).to_string(),
                    median_ms: Some(1e-9),
                })
                .collect();
            // `gpu_frame_ms` needs a measured frame span, which a real run carries beside its passes.
            report.gpu.frame_median_ms = Some(1e-9);
            // A `[views]` key names a scene's own view, so the run is given a row for each.
            report
                .gpu
                .passes
                .extend(budget.views.keys().map(|name| PassTiming {
                    name: format!("view:{name}"),
                    median_ms: Some(1e-9),
                }));
            report.sim.systems = budget
                .systems
                .keys()
                .chain(budget.systems_max.keys())
                .map(|name| SystemTiming {
                    name: name.clone(),
                    median_ms: 0.0,
                    tail: None,
                })
                .collect();
            let over = check_budget(&report, &budget);
            assert!(over.is_empty(), "{}: {over:?}", path.display());
        }
    }

    #[test]
    fn unproducible_system_name_is_l4006() {
        // "nonexistent" matches no system this engine ever registered — the misnamed-budget-key bug
        // (audit finding 1.6): a renamed/deleted/typo'd system must not silently pass.
        let budget = Budget {
            frame_total_ms: None,
            systems: BTreeMap::from([("nonexistent".to_string(), 0.0)]),
            passes: BTreeMap::new(),
            ..Budget::default()
        };
        let over = check_budget(&sample_report(), &budget);
        assert_eq!(over.len(), 1);
        assert_eq!(over[0].code, code::BUDGET_UNKNOWN_KEY);
        assert!(over[0].message.contains("nonexistent"));
    }

    #[test]
    fn unproducible_pass_name_is_l4006() {
        // Not one of the frame graph's fixed pass names — cannot ever be produced.
        let budget = Budget {
            frame_total_ms: None,
            systems: BTreeMap::new(),
            passes: BTreeMap::from([("nonexistent".to_string(), 0.0)]),
            ..Budget::default()
        };
        let over = check_budget(&sample_report(), &budget);
        assert_eq!(over.len(), 1);
        assert_eq!(over[0].code, code::BUDGET_UNKNOWN_KEY);
    }

    #[test]
    fn renamed_system_key_is_l4006_even_without_a_close_typo_match() {
        // A real near-miss: a system renamed `auto_fire` -> `fire`.
        // The two names are too far apart (5-character edit distance) for the typo-suggestion budget,
        // so no "nearest match" fires — but the stale key must still be flagged rather than silently
        // passing, which is the bug this fixes.
        let mut report = sample_report();
        report.sim.systems.push(SystemTiming {
            name: "fire".to_string(),
            median_ms: 0.01,
            tail: None,
        });
        let budget = Budget {
            frame_total_ms: None,
            systems: BTreeMap::from([("auto_fire".to_string(), 0.05)]),
            passes: BTreeMap::new(),
            ..Budget::default()
        };
        let over = check_budget(&report, &budget);
        assert_eq!(over.len(), 1);
        assert_eq!(over[0].code, code::BUDGET_UNKNOWN_KEY);
    }

    #[test]
    fn typo_system_key_suggests_the_nearest_match() {
        // A genuine typo (one transposed letter) is close enough for `suggest::nearest` to name the
        // likely fix in the help text.
        let budget = Budget {
            frame_total_ms: None,
            systems: BTreeMap::from([("bmup".to_string(), 0.05)]),
            passes: BTreeMap::new(),
            ..Budget::default()
        };
        let over = check_budget(&sample_report(), &budget);
        assert_eq!(over.len(), 1);
        assert_eq!(over[0].code, code::BUDGET_UNKNOWN_KEY);
        let help = over[0].help.as_deref().unwrap_or_default();
        assert!(
            help.contains("bump"),
            "help should name the nearest match `bump`: {help}"
        );
    }

    #[test]
    fn cluster_build_over_budget_is_l4005_and_under_is_quiet() {
        let over = check_budget(
            &clustered_report(0.2),
            &Budget {
                cluster_build_ms: Some(0.15),
                ..Budget::default()
            },
        );
        assert_eq!(over.len(), 1);
        assert_eq!(over[0].code, code::BUDGET_EXCEEDED);
        assert!(
            over[0].message.contains("cluster build"),
            "the message must name the line: {}",
            over[0].message
        );

        assert!(
            check_budget(
                &clustered_report(0.2),
                &Budget {
                    cluster_build_ms: Some(0.25),
                    ..Budget::default()
                }
            )
            .is_empty()
        );
    }

    #[test]
    fn a_report_without_a_cluster_section_skips_the_cluster_ceiling() {
        // The shape every live (`--attach`) capture has: the frames it measured built their cluster
        // tables inside a render, so nothing was measured here and nothing can be over budget. A
        // zero ceiling must stay quiet rather than fail — the same skip rule `[post_groups]` uses,
        // so one budget file gates the same line on the host that can answer for it and says
        // nothing on the one that cannot.
        assert!(sample_report().cluster.is_none());
        assert!(
            check_budget(
                &sample_report(),
                &Budget {
                    cluster_build_ms: Some(0.0),
                    ..Budget::default()
                }
            )
            .is_empty()
        );
    }

    #[test]
    fn extract_over_budget_is_l4005_and_under_is_quiet() {
        // `sample_sequential` gives every `SEQUENTIAL_NAMES` entry (including `extract`) a 0.01 ms
        // median, so `sample_report` already carries the entry this line checks.
        let over = check_budget(
            &sample_report(),
            &Budget {
                extract_ms: Some(0.005),
                ..Budget::default()
            },
        );
        assert_eq!(over.len(), 1);
        assert_eq!(over[0].code, code::BUDGET_EXCEEDED);
        assert!(
            over[0].message.contains("extract"),
            "the message must name the line: {}",
            over[0].message
        );

        assert!(
            check_budget(
                &sample_report(),
                &Budget {
                    extract_ms: Some(0.02),
                    ..Budget::default()
                }
            )
            .is_empty()
        );
    }

    #[test]
    fn a_report_without_an_extract_entry_skips_the_extract_ceiling() {
        // The shape a hand-built report without a `sim.sequential` section has: nothing was
        // measured, so nothing can be over budget — the same skip rule `cluster_build_ms` uses.
        let mut report = sample_report();
        report.sim.sequential.clear();
        assert!(
            check_budget(
                &report,
                &Budget {
                    extract_ms: Some(0.0),
                    ..Budget::default()
                }
            )
            .is_empty()
        );
    }

    #[test]
    fn unreadable_budget_file_is_l4004() {
        let diagnostic = load_budget(Path::new("does/not/exist.toml")).unwrap_err();
        assert_eq!(diagnostic.code, code::BUDGET_FILE_INVALID);
    }

    #[test]
    fn a_quality_that_names_no_preset_is_l4004() {
        let path =
            std::env::temp_dir().join(format!("ludion-budget-quality-{}.toml", std::process::id()));
        for name in ["custom", "ultra", "Medium"] {
            std::fs::write(&path, format!("quality = \"{name}\"\n")).expect("writable");
            let diagnostic = load_budget(&path).expect_err("not a preset name");
            assert_eq!(diagnostic.code, code::BUDGET_FILE_INVALID);
            let rendered = diagnostic.to_string();
            assert!(rendered.contains(name), "{rendered}");
            assert!(rendered.contains("low, medium, high, full"), "{rendered}");
        }
        std::fs::write(&path, "quality = \"medium\"\n").expect("writable");
        let budget = load_budget(&path).expect("a preset name");
        assert_eq!(budget.quality.as_deref(), Some("medium"));
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn invalid_budget_toml_is_l4004() {
        let dir =
            std::env::temp_dir().join(format!("ludion-engine-budget-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("bad-budget.toml");
        // An unknown key trips `deny_unknown_fields`; malformed syntax would too.
        std::fs::write(&path, "frame_total = 1.0\n").unwrap();
        let diagnostic = load_budget(&path).unwrap_err();
        assert_eq!(diagnostic.code, code::BUDGET_FILE_INVALID);
        let _ = std::fs::remove_file(&path);
    }

    fn framed_report(median_ms: Option<f64>, max_ms: f64) -> ProfileReport {
        let mut report = sample_report();
        report.gpu.available = true;
        report.gpu.timestamps_supported = true;
        report.gpu.frame_median_ms = median_ms;
        report.gpu.frame_tail = median_ms.map(|_| TimingTail {
            max_ms,
            max_frame: 17,
            p99_ms: max_ms,
        });
        report
    }

    #[test]
    fn gpu_frame_keys_breach_with_l4005_and_pass_under_the_limit() {
        let report = framed_report(Some(4.0), 9.0);
        let over = check_budget(
            &report,
            &Budget {
                gpu_frame_ms: Some(3.0),
                gpu_frame_max_ms: Some(8.0),
                ..Budget::default()
            },
        );
        assert_eq!(over.len(), 2, "{over:?}");
        assert!(over.iter().all(|d| d.code == code::BUDGET_EXCEEDED));
        assert!(over.iter().any(|d| d.message.contains("GPU frame: median")));
        assert!(over.iter().any(|d| d.message.contains("worst at frame 17")));

        let roomy = Budget {
            gpu_frame_ms: Some(5.0),
            gpu_frame_max_ms: Some(10.0),
            ..Budget::default()
        };
        assert!(check_budget(&report, &roomy).is_empty());
    }

    #[test]
    fn a_gated_gpu_frame_key_with_no_span_is_l4019_once() {
        let budget = Budget {
            gpu_frame_ms: Some(100.0),
            gpu_frame_max_ms: Some(100.0),
            ..Budget::default()
        };
        // Timestamps work but this backend proved no timeline: the third reason.
        let over = check_budget(&framed_report(None, 0.0), &budget);
        assert_eq!(over.len(), 1, "{over:?}");
        assert_eq!(over[0].code, code::BUDGET_GPU_UNMEASURED);
        assert!(over[0].message.contains("one queue timeline"), "{over:?}");
        assert!(over[0].message.contains("gpu_frame_ms"), "{over:?}");

        // No timestamps at all, with a pass line also gated: still one diagnostic.
        let mut report = framed_report(None, 0.0);
        report.gpu.timestamps_supported = false;
        let both = Budget {
            passes: BTreeMap::from([("scene".to_string(), 100.0)]),
            ..budget
        };
        let over = check_budget(&report, &both);
        assert_eq!(over.len(), 1, "{over:?}");
        assert!(over[0].message.contains("no timestamp queries"), "{over:?}");
    }

    #[test]
    fn valid_budget_parses_the_gpu_frame_keys() {
        let budget: Budget = toml::from_str(
            "gpu_frame_ms = 5.0
gpu_frame_max_ms = 9.5
",
        )
        .unwrap();
        assert_eq!(budget.gpu_frame_ms, Some(5.0));
        assert_eq!(budget.gpu_frame_max_ms, Some(9.5));
    }

    #[test]
    fn valid_budget_parses() {
        let text = "frame_total_ms = 1.0\npost_total_ms = 0.4\ncluster_build_ms = 0.25\nextract_ms = 0.5\n\n[systems]\nbump = 0.8\n\n[passes]\nscene = 6.0\ncomposite = 3.0\n\n[post_groups]\nbloom = 0.3\n";
        let budget: Budget = toml::from_str(text).unwrap();
        assert_eq!(budget.frame_total_ms, Some(1.0));
        assert_eq!(budget.post_total_ms, Some(0.4));
        assert_eq!(budget.cluster_build_ms, Some(0.25));
        assert_eq!(budget.extract_ms, Some(0.5));
        assert_eq!(budget.systems["bump"], 0.8);
        assert_eq!(budget.passes["scene"], 6.0);
        assert_eq!(budget.post_groups["bloom"], 0.3);
    }

    #[test]
    fn post_group_sums_its_measured_members() {
        // Eleven pyramid-chain passes at 0.01 ms each = 0.11 ms. A ceiling just above passes; the
        // same ceiling applied to any single member would pass trivially, so the sum is what is
        // being tested.
        let report = pyramid_report();
        let under = Budget {
            post_groups: BTreeMap::from([("bloom".to_string(), 0.111)]),
            ..Budget::default()
        };
        assert!(check_budget(&report, &under).is_empty());

        let over = check_budget(
            &report,
            &Budget {
                post_groups: BTreeMap::from([("bloom".to_string(), 0.109)]),
                ..Budget::default()
            },
        );
        assert_eq!(
            over.len(),
            1,
            "one diagnostic for the group, not per member"
        );
        assert_eq!(over[0].code, code::BUDGET_EXCEEDED);
        assert!(
            over[0].message.contains("post group `bloom`") && over[0].message.contains("11 passes"),
            "the message must read as an aggregate, not a single pass: {}",
            over[0].message
        );
    }

    #[test]
    fn post_group_with_no_measured_member_skips() {
        // `sample_report` measured only `scene` — the shape of a run with no GPU adapter, or of a
        // scene whose effect never ran. Nothing was measured, so nothing can be over budget: a zero
        // ceiling must stay quiet rather than fail.
        let budget = Budget {
            post_total_ms: Some(0.0),
            post_groups: BTreeMap::from([("bloom".to_string(), 0.0)]),
            ..Budget::default()
        };
        assert!(check_budget(&sample_report(), &budget).is_empty());
    }

    /// `sample_report` plus a `radar` view: its span row and a `scene` and a `bloom_down_1` pass row.
    fn viewed_report(span: Option<f64>) -> ProfileReport {
        let mut report = pyramid_report();
        for (name, median_ms) in [
            ("view:radar", span),
            ("view:radar/scene", Some(0.5)),
            ("view:radar/bloom_down_1", Some(9.0)),
        ] {
            report.gpu.passes.push(PassTiming {
                name: name.to_string(),
                median_ms,
            });
        }
        report
    }

    fn views_budget(name: &str, limit: f64) -> Budget {
        Budget {
            views: BTreeMap::from([(name.to_string(), limit)]),
            ..Budget::default()
        }
    }

    #[test]
    fn a_views_key_over_its_ceiling_is_l4005_and_under_passes() {
        let report = viewed_report(Some(0.8));
        assert!(check_budget(&report, &views_budget("radar", 1.2)).is_empty());
        let over = check_budget(&report, &views_budget("radar", 0.5));
        assert_eq!(over.len(), 1, "{over:?}");
        assert_eq!(over[0].code, code::BUDGET_EXCEEDED);
        assert!(over[0].message.contains("view `radar`"), "{over:?}");
    }

    #[test]
    fn a_views_key_with_a_null_or_zero_span_is_l4019() {
        for span in [None, Some(0.0)] {
            let over = check_budget(&viewed_report(span), &views_budget("radar", 1.2));
            assert_eq!(over.len(), 1, "{span:?}: {over:?}");
            assert_eq!(over[0].code, code::BUDGET_GPU_UNMEASURED);
            assert!(over[0].message.contains("view `radar`"), "{over:?}");
        }
    }

    #[test]
    fn an_unknown_views_key_is_l4006_listing_the_measured_views() {
        let over = check_budget(&viewed_report(Some(0.8)), &views_budget("radr", 1.2));
        assert_eq!(over.len(), 1, "{over:?}");
        assert_eq!(over[0].code, code::BUDGET_UNKNOWN_KEY);
        assert!(
            over[0]
                .help
                .as_deref()
                .unwrap_or_default()
                .contains("`radar`"),
            "{over:?}"
        );
        // A scene with no view at all, GPU measured: still a mistake in the budget.
        let none = check_budget(&pyramid_report(), &views_budget("radar", 1.2));
        assert_eq!(none.len(), 1, "{none:?}");
        assert_eq!(none[0].code, code::BUDGET_UNKNOWN_KEY);
    }

    #[test]
    fn a_views_key_against_a_run_with_no_gpu_is_one_l4019() {
        let mut report = viewed_report(Some(0.8));
        report.gpu.available = false;
        let over = check_budget(&report, &views_budget("radar", 1.2));
        assert_eq!(over.len(), 1, "{over:?}");
        assert_eq!(over[0].code, code::BUDGET_GPU_UNMEASURED);
        assert!(over[0].message.contains("[views]"), "{over:?}");
    }

    #[test]
    fn view_rows_never_satisfy_or_trip_passes_and_post_total() {
        let report = viewed_report(Some(0.8));
        // `view:radar/scene` (0.5) and `view:radar/bloom_down_1` (9.0) are not the main `scene` (3.0).
        let passes = Budget {
            passes: BTreeMap::from([("scene".to_string(), 3.5)]),
            ..Budget::default()
        };
        assert!(check_budget(&report, &passes).is_empty());
        let missing = Budget {
            passes: BTreeMap::from([("view:radar".to_string(), 3.5)]),
            ..Budget::default()
        };
        assert_eq!(
            check_budget(&report, &missing)[0].code,
            code::BUDGET_UNKNOWN_KEY
        );
        // The 9.0 ms view bloom row stays out of the post chain's 0.11 ms.
        let post = Budget {
            post_total_ms: Some(0.111),
            ..Budget::default()
        };
        assert!(check_budget(&report, &post).is_empty());
    }

    #[test]
    fn valid_budget_parses_the_views_table() {
        let budget: Budget = toml::from_str("[views]\nradar = 1.2\n").unwrap();
        assert_eq!(budget.views["radar"], 1.2);
    }

    #[test]
    fn a_bare_or_out_of_range_pyramid_pass_key_is_l4006() {
        let key = |name: &str| Budget {
            passes: BTreeMap::from([(name.to_string(), 1.0)]),
            ..Budget::default()
        };
        for name in ["hiz_reduce", "ssr_color_reduce"] {
            let over = check_budget(&pyramid_report(), &key(name));
            assert_eq!(over.len(), 1, "{name}: {over:?}");
            assert_eq!(over[0].code, code::BUDGET_UNKNOWN_KEY);
            let help = over[0].help.as_deref().unwrap_or_default();
            assert!(
                help.contains("`ssr` post group") && help.contains(&format!("{name}_1")),
                "{name}: {help}"
            );
        }
        for name in ["hiz_reduce_99", "hiz_reduce_0", "ssr_color_reduce_32"] {
            let over = check_budget(&pyramid_report(), &key(name));
            assert_eq!(over.len(), 1, "{name}: {over:?}");
            assert_eq!(over[0].code, code::BUDGET_UNKNOWN_KEY);
        }
        assert!(check_budget(&pyramid_report(), &key("hiz_reduce_1")).is_empty());
    }

    #[test]
    fn unknown_post_group_name_is_l4006() {
        // Not one of the fixed group names — a rename, a deletion, or (here) a typo. Left
        // unchecked the ceiling would never fire again.
        let budget = Budget {
            post_groups: BTreeMap::from([("blom".to_string(), 0.0)]),
            ..Budget::default()
        };
        let over = check_budget(&pyramid_report(), &budget);
        assert_eq!(over.len(), 1);
        assert_eq!(over[0].code, code::BUDGET_UNKNOWN_KEY);
        assert!(over[0].message.contains("post group `blom`"));
        let help = over[0].help.as_deref().unwrap_or_default();
        assert!(
            help.contains("bloom"),
            "help should name the nearest group `bloom`: {help}"
        );
    }

    #[test]
    fn post_total_sums_every_group() {
        // With one group defined, the total equals it — but it is computed independently, over the
        // union of every group's members, and gets its own diagnostic.
        let report = pyramid_report();
        assert!(
            check_budget(
                &report,
                &Budget {
                    post_total_ms: Some(0.111),
                    ..Budget::default()
                }
            )
            .is_empty()
        );

        let over = check_budget(
            &report,
            &Budget {
                post_total_ms: Some(0.109),
                ..Budget::default()
            },
        );
        assert_eq!(over.len(), 1);
        assert_eq!(over[0].code, code::BUDGET_EXCEEDED);
        assert!(over[0].message.contains("post total"));
    }

    #[test]
    fn every_post_group_member_is_a_producible_pass() {
        // A group's members are `pass::*` constants, so this cannot drift by a typo — but it can
        // drift by a *deletion*: a pass removed from the frame graph leaves `KNOWN_PASS_NAMES` and
        // would leave a group silently summing one fewer thing.
        for (group, members) in POST_GROUPS {
            for member in members {
                assert!(
                    KNOWN_PASS_NAMES.contains(member),
                    "post group `{group}` names `{member}`, which is not a producible pass"
                );
            }
        }
    }

    /// Every pass any chain can schedule — each optional effect on, at a super-sampled and a
    /// sub-sampled render scale — is a name a budget may use. This is what keeps `KNOWN_PASS_NAMES`
    /// from drifting behind the frame graph.
    #[test]
    fn every_scheduled_pass_is_producible() {
        use ludion_renderer::{
            DebugView, FrameSize, PostChain, RenderScale, dump_frame_graph_json,
        };
        let everything = PostChain {
            ui: true,
            shadow_map: Some(1024),
            sun_cascades: Some(4),
            ssao: true,
            shafts: true,
            medium_scatter: true,
            local_scatter: true,
            medium_gi: true,
            mesh_medium: true,
            mesh_coat: true,
            transparent_medium: true,
            dof: true,
            paint: Some(ludion_renderer::QualityParams::LOW.paint_scale),
            cloud_march: Some(ludion_renderer::QualityParams::HIGH.cloud_scale),
            anamorphic: true,
            exposure_meter: true,
            gi_inject: Some([4, 4, 4]),
            cull: Some(ludion_renderer::CullShape::for_counts(1000, 8, 4, 1)),
            debug_lines: true,
            screen_effects: 4,
            ssr: Some(0.5),
            ssr_view: Some(DebugView::SsrConfidence),
            probe_view: true,
            local_shadow_view: false,
            sun_cascade_view: false,
            irradiance_view: false,
            exposure_meter_view: false,
            probe_relight: true,
            drop_shadow_atlas: Some(256),
            local_shadow_atlas: Some(256),
            decals: true,
            lit_decals: true,
            decal_receivers: true,
            transparent_cover: true,
            fog: true,
            silhouette: false,
            rain: false,
            rain_view: false,
            rain_shadowed: false,
            particles_shadowed: false,
            particles_soft: false,
            motion_blur: true,
            blended: false,
            blend_nearest: false,
            aa: ludion_renderer::AntiAliasing::Off,
        };
        // A debug view replaces the AA, so the SMAA passes are only producible with every view off.
        let smaa = PostChain {
            aa: ludion_renderer::AntiAliasing::Smaa,
            ssr_view: None,
            probe_view: false,
            ..everything
        };
        let sizes = [
            FrameSize::native(1280, 720),
            FrameSize::scaled(1280, 720, RenderScale::new(2.0).unwrap()),
            FrameSize::scaled(1280, 720, RenderScale::new(0.5).unwrap()),
        ];
        for size in sizes {
            for chain in [PostChain::default(), everything, smaa] {
                let json = dump_frame_graph_json(size, chain).expect("the graph schedules");
                let dump: serde_json::Value = serde_json::from_str(&json).unwrap();
                for pass in dump["passes"].as_array().expect("passes array") {
                    let name = pass["name"].as_str().expect("pass name");
                    assert!(
                        KNOWN_PASS_NAMES.iter().any(|m| pass_matches(m, name)),
                        "the frame graph schedules `{name}`, which no budget key can name"
                    );
                }
            }
        }
    }

    #[test]
    fn pass_matches_takes_a_level_suffix_only_on_mipped_kinds() {
        assert!(pass_matches("hiz_reduce", "hiz_reduce_3"));
        assert!(pass_matches("ssr_color_reduce", "ssr_color_reduce_12"));
        assert!(pass_matches("hiz_reduce", "hiz_reduce"));
        assert!(!pass_matches("hiz_reduce", "hiz_reduce_"));
        assert!(!pass_matches("hiz_reduce", "hiz_reduce_x"));
        assert!(!pass_matches("hiz_reduce", "hiz_reduce3"));
        assert!(!pass_matches("ssr_trace", "ssr_trace_1"));
    }

    #[test]
    fn the_ssr_group_sums_its_pyramid_levels_and_the_trace() {
        let mut report = sample_report();
        report.gpu.passes.extend(
            [
                "hiz_seed",
                "hiz_reduce_1",
                "hiz_reduce_2",
                "ssr_trace",
                "ssr_blend",
                "reflections",
            ]
            .map(|name| PassTiming {
                name: name.to_string(),
                median_ms: Some(0.5),
            }),
        );
        let (sum, counted) = measured_sum(
            &report,
            POST_GROUPS.iter().find(|(g, _)| *g == "ssr").unwrap().1,
        )
        .expect("measured");
        assert_eq!(counted, 5, "reflections is not in the group");
        assert!((sum - 2.5).abs() < 1e-9);

        let budget = |ms| Budget {
            post_groups: BTreeMap::from([("ssr".to_string(), ms)]),
            ..Budget::default()
        };
        assert!(check_budget(&report, &budget(3.0)).is_empty());
        let over = check_budget(&report, &budget(1.0));
        assert_eq!(over.len(), 1);
        assert_eq!(over[0].code, code::BUDGET_EXCEEDED);

        let by_level = Budget {
            passes: BTreeMap::from([("hiz_reduce_4".to_string(), 1.0)]),
            ..Budget::default()
        };
        assert!(check_budget(&report, &by_level).is_empty());
    }

    /// The `ssao` group spans the whole effect — the prepass included. The prepass is not itself a
    /// post pass, but it exists for exactly one reason and turning ambient occlusion on is what
    /// schedules it, so a budget that named only the two screen-space passes would put a ceiling on
    /// part of a cost and call it the effect's.
    #[test]
    fn the_ssao_group_budgets_the_whole_effect_including_its_prepass() {
        let (_, members) = POST_GROUPS
            .iter()
            .find(|(name, _)| *name == "ssao")
            .expect("the ssao group exists");
        assert_eq!(
            *members,
            [
                ludion_renderer::graph::pass::PREPASS,
                ludion_renderer::graph::pass::SSAO,
                ludion_renderer::graph::pass::SSAO_BLUR,
            ],
        );
        // And no one-member group beside it: `prepass` is budgetable as a `[passes]` line, which is
        // the one way to put a ceiling on one pass.
        assert!(
            !POST_GROUPS.iter().any(|(name, _)| *name == "prepass"),
            "a one-member `prepass` group would be a second way to budget one number",
        );
    }

    // ---- replay profile and tails ----

    struct Sink(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);
    impl std::io::Write for Sink {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    fn counter_builder() -> crate::EngineBuilder {
        Engine::builder()
            .components(|reg| reg.register::<Counter>("Counter"))
            .system("bump", bump)
    }

    /// A ten-tick recording of the counter scene, in memory.
    fn ten_tick_replay() -> Vec<u8> {
        let sink = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let mut live = counter_engine();
        live.load_inline_scene(SCENE).unwrap();
        live.set_recording(Sink(sink.clone())).unwrap();
        crate::drive_hashes(
            &mut live,
            vec![Command::SimStep(SimStepParams {
                ticks: 10,
                hash: false,
            })],
        )
        .unwrap();
        live.stop_recording().unwrap();
        sink.lock().unwrap().clone()
    }

    #[test]
    fn replay_profile_is_hash_neutral() {
        let bytes = ten_tick_replay();
        let mut plain = crate::replay_with(counter_builder(), &bytes, ".", |_, _| {
            Ok(std::ops::ControlFlow::Continue(()))
        })
        .unwrap();
        let (report, mut profiled) =
            profile_replay_engine(counter_builder(), &bytes, ".", 3, None, "run".into()).unwrap();

        assert_eq!(
            plain.world_hash().unwrap(),
            profiled.world_hash().unwrap(),
            "profiling a replay must not perturb the WorldHash"
        );
        assert_eq!(profiled.frame().as_u64(), 10);
        assert!(report.sim.systems.iter().any(|s| s.name == "bump"));
    }

    #[test]
    fn replay_profile_window_and_tails() {
        let bytes = ten_tick_replay();
        let report =
            profile_replay(counter_builder(), &bytes, ".", 3, Some(7), "run".into()).unwrap();

        assert_eq!(report.measured_frames, 5);
        assert_eq!(report.warmup_frames, 2);
        assert_eq!(report.scene, "run");
        assert!(!report.gpu.available);
        assert!(report.cluster.is_none());
        assert!(report.whole_frame.is_none());
        let samples = report.samples.as_ref().unwrap();
        assert_eq!(samples.frames, vec![3, 4, 5, 6, 7]);

        let mut timings: Vec<&SystemTiming> = report.sim.systems.iter().collect();
        timings.extend(&report.sim.sequential);
        assert!(!timings.is_empty());
        for timing in timings {
            let tail = timing
                .tail
                .as_ref()
                .expect("a replay profile fills every tail");
            assert!(
                (3..=7).contains(&tail.max_frame),
                "{}: {tail:?}",
                timing.name
            );
            assert!(timing.median_ms <= tail.p99_ms && tail.p99_ms <= tail.max_ms);
        }
        let total = report.sim.frame_total_tail.as_ref().unwrap();
        assert!((3..=7).contains(&total.max_frame));
        assert!(report.sim.frame_total_median_ms <= total.p99_ms && total.p99_ms <= total.max_ms);
    }

    #[test]
    fn replay_profile_window_out_of_range_is_l3021() {
        let bytes = ten_tick_replay();
        for (from, to) in [(3, Some(11)), (8, Some(7))] {
            let error = profile_replay(counter_builder(), &bytes, ".", from, to, "run".into())
                .expect_err("the window is outside the recording");
            assert_eq!(error.code, code::REPLAY_FRAME_WINDOW);
            assert!(
                error.message.contains("profile-replay"),
                "{}",
                error.message
            );
        }
    }

    #[test]
    fn replay_profile_window_measuring_no_frame_is_l3021() {
        let bytes = ten_tick_replay();
        let error = profile_replay(counter_builder(), &bytes, ".", 0, Some(0), "run".into())
            .expect_err("frame 0 is the loaded world; no tick produces it");
        assert_eq!(error.code, code::REPLAY_FRAME_WINDOW);
        assert!(
            error.message.contains("measured no frame"),
            "{}",
            error.message
        );
    }

    #[test]
    fn profiling_zero_frames_of_a_scene_is_l3021() {
        let mut engine = counter_engine();
        engine.load_inline_scene(SCENE).unwrap();
        let errors = profile_engine(&mut engine, "inline".into(), 0, 1)
            .expect_err("a zero-frame profile has no column to reduce");
        assert_eq!(errors[0].code, code::REPLAY_FRAME_WINDOW);
    }

    /// Logs each load span's begin (`true`) and end (`false`).
    struct SpanLog(std::sync::Arc<std::sync::Mutex<Vec<(bool, LoadPhase)>>>);

    impl LoadObserver for SpanLog {
        fn begin(&mut self, phase: LoadPhase) {
            self.0.lock().unwrap().push((true, phase));
        }
        fn end(&mut self, phase: LoadPhase) {
            self.0.lock().unwrap().push((false, phase));
        }
        fn decoded(&mut self, _: LoadKind, _: &str, _: u64) {}
        fn reused(&mut self, _: LoadKind, _: &str) {}
        fn cooked(&mut self, _: LoadKind, _: &str, _: u64) {}
    }

    #[derive(Serialize, Deserialize, JsonSchema, Clone)]
    struct Gadget {
        power: f32,
    }

    #[test]
    fn an_observed_scene_load_brackets_the_doc_walk_inside_the_scene_phase() {
        let dir = scratch("docs-span");
        let doc = dir.join("gadget.yaml");
        std::fs::write(&doc, "format: 1\nkind: gadget\npower: 1.0\n").unwrap();
        let mut engine = Engine::builder()
            .doc_kind::<Gadget>("gadget")
            .project_root(&dir)
            .build()
            .unwrap();
        let log = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        engine.set_load_observer(Box::new(SpanLog(log.clone())));

        engine
            .load_inline_scene("format: 1\nentities: []\n")
            .unwrap();
        let spans = log.lock().unwrap().clone();
        assert_eq!(
            spans[..3],
            [
                (true, LoadPhase::Scene),
                (true, LoadPhase::Docs),
                (false, LoadPhase::Docs)
            ]
        );
        assert_eq!(spans.last(), Some(&(false, LoadPhase::Scene)));

        // A doc broken after boot fails the walk; the Docs span still closes inside Scene.
        std::fs::write(&doc, "format: 1\nkind: gadget\npower: not-a-number\n").unwrap();
        log.lock().unwrap().clear();
        engine
            .load_inline_scene("format: 1\nentities: []\n")
            .expect_err("the walk rejects the malformed doc");
        let spans = log.lock().unwrap().clone();
        let end_docs = spans
            .iter()
            .position(|s| *s == (false, LoadPhase::Docs))
            .expect("Docs is closed on the error path");
        let end_scene = spans
            .iter()
            .position(|s| *s == (false, LoadPhase::Scene))
            .expect("Scene is closed on the error path");
        assert!(end_docs < end_scene, "{spans:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A scratch directory holding the scenes a recording loads.
    fn scratch(name: &str) -> std::path::PathBuf {
        let dir =
            std::env::temp_dir().join(format!("ludion-profile-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("reload.yaml"), SCENE).unwrap();
        dir
    }

    /// Records `commands` against the counter scene, in memory.
    fn record_counter(dir: &Path, commands: Vec<Command>) -> Vec<u8> {
        let sink = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let mut live = counter_builder().project_root(dir).build().unwrap();
        live.load_inline_scene(SCENE).unwrap();
        live.set_recording(Sink(sink.clone())).unwrap();
        crate::drive_hashes(&mut live, commands).unwrap();
        live.stop_recording().unwrap();
        sink.lock().unwrap().clone()
    }

    fn step(ticks: u64) -> Command {
        Command::SimStep(SimStepParams { ticks, hash: false })
    }

    fn scene_load() -> Command {
        Command::SceneLoad(ludion_protocol::command::SceneLoadParams {
            path: "reload.yaml".into(),
        })
    }

    #[test]
    fn a_scene_load_after_a_tick_refuses_the_frame_windowed_tools() {
        let dir = scratch("load-after-tick");
        let bytes = record_counter(&dir, vec![step(3), scene_load(), step(3)]);

        let error = profile_replay(counter_builder(), &bytes, &dir, 1, None, "run".into())
            .expect_err("the load resets the frame mid-replay");
        assert_eq!(error.code, code::REPLAY_FRAME_WINDOW);
        assert!(
            error.message.contains("scene.load") && error.message.contains("drive action #"),
            "{}",
            error.message
        );

        let error = crate::replay_render_frames(
            counter_builder(),
            &bytes,
            &dir,
            crate::ReplayFramesRequest {
                from: 0,
                to: None,
                width: 64,
                height: 64,
                debug: crate::DebugCategories::None,
            },
            |_, _| panic!("a refused replay renders nothing"),
        )
        .expect_err("replay-to-frames refuses it too");
        assert_eq!(error.code, code::REPLAY_FRAME_WINDOW);
    }

    #[test]
    fn a_scene_load_before_the_first_tick_still_profiles() {
        let dir = scratch("load-before-tick");
        let bytes = record_counter(&dir, vec![scene_load(), step(4)]);
        let report = profile_replay(counter_builder(), &bytes, &dir, 1, None, "run".into())
            .expect("a load at frame 0 resets 0 to 0");
        assert!(report.measured_frames > 0);
    }

    #[test]
    fn an_engine_restore_refuses_the_frame_windowed_tools() {
        let dir = scratch("restore");
        let sink = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let mut live = counter_builder().project_root(&dir).build().unwrap();
        live.load_inline_scene(SCENE).unwrap();
        live.set_recording(Sink(sink.clone())).unwrap();
        crate::drive_hashes(&mut live, vec![step(2)]).unwrap();
        let ludion_protocol::ResponseBody::Snapshot { snapshot } =
            live.execute(Command::EngineSnapshot).unwrap().body
        else {
            panic!("expected a snapshot");
        };
        crate::drive_hashes(
            &mut live,
            vec![
                Command::EngineRestore(ludion_protocol::command::EngineRestoreParams { snapshot }),
                step(2),
            ],
        )
        .unwrap();
        live.stop_recording().unwrap();
        let bytes = sink.lock().unwrap().clone();

        let error = profile_replay(counter_builder(), &bytes, &dir, 1, None, "run".into())
            .expect_err("a restore jumps the frame");
        assert_eq!(error.code, code::REPLAY_FRAME_WINDOW);
        assert!(
            error.message.contains("engine.restore"),
            "{}",
            error.message
        );
    }

    /// Two `sim.step` records whose ticks overflow `u64` when summed: hand-written, because the
    /// recorder can never produce them.
    #[test]
    fn step_records_totalling_more_than_u64_are_l3010_not_an_overflow() {
        use ludion_protocol::replay::{
            REPLAY_FORMAT_VERSION, ReplayHeader, ReplayWriter, SceneRef,
        };
        let header = ReplayHeader {
            format_version: REPLAY_FORMAT_VERSION,
            engine_version: "0.0.0".into(),
            protocol_version: ludion_protocol::PROTOCOL_VERSION,
            schema_hash: ludion_protocol::schema::schema_hash(),
            scene: SceneRef::Inline {
                document: SCENE.into(),
            },
            seed: 7,
            profile: None,
            render_extent: None,
            replay_content_hash: None,
            game: None,
            save_docs: Default::default(),
        };
        let mut writer = ReplayWriter::new(Vec::new(), &header).unwrap();
        let huge = Command::SimStep(SimStepParams {
            ticks: u64::MAX / 2 + 1,
            hash: false,
        });
        writer
            .write_command(ludion_core::time::FrameIndex::ZERO, &huge)
            .unwrap();
        writer
            .write_command(ludion_core::time::FrameIndex::ZERO, &huge)
            .unwrap();
        let bytes = writer.into_inner().unwrap();

        let error = profile_replay(counter_builder(), &bytes, ".", 0, Some(0), "run".into())
            .expect_err("the total does not fit a frame index");
        assert_eq!(error.code, code::REPLAY_FORMAT);
    }

    const SWITCH_START: &str = "\
format: 1
seed: 7
entities:
  - name: player
    components:
      Transform: {}
";

    const SWITCH_NEXT: &str = "\
format: 1
seed: 9
entities:
  - name: gate-from-start
    components:
      Transform: {}
  - name: rider
    components:
      Transform: {}
      PathFollower: {}
";

    /// Requests a switch to `next.yaml` on frame 2, carrying the `player` entity.
    fn switch_on_frame_two(world: &mut World, ctx: &ludion_ecs::SystemCtx) {
        // Fixed work: an early-return system is shorter than a clock tick and would time as zero.
        let mut x = std::hint::black_box(0x9E37_79B9_7F4A_7C15u64);
        for _ in 0..8000 {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
        }
        std::hint::black_box(x);
        if ctx.frame.as_u64() != 2 {
            return;
        }
        let player = world.entities().find(|&id| {
            world
                .get::<crate::components::Name>(id)
                .ok()
                .flatten()
                .is_some_and(|name| name.0 == "player")
        });
        if let (Some(player), Some(switch)) = (
            player,
            world.resource_mut::<crate::transition::SceneSwitch>(),
        ) {
            switch.request(
                "next.yaml".to_string(),
                "gate-from-start".to_string(),
                vec![player],
            );
        }
    }

    /// A schedule rebuilt mid-run (the district switch rebuilds it) must not shift one system's
    /// samples onto another: each system keeps its own column across the rebuild.
    #[test]
    fn a_schedule_rebuilt_mid_replay_keeps_each_systems_samples() {
        let dir = scratch("schedule-rebuild");
        std::fs::write(dir.join("next.yaml"), SWITCH_NEXT).unwrap();
        let game = || {
            Engine::builder()
                .system("switch_on_frame_two", switch_on_frame_two)
                .project_root(&dir)
        };
        let sink = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let mut live = game().build().unwrap();
        live.load_inline_scene(SWITCH_START).unwrap();
        live.set_recording(Sink(sink.clone())).unwrap();
        crate::drive_hashes(&mut live, vec![step(6)]).unwrap();
        live.stop_recording().unwrap();
        let bytes = sink.lock().unwrap().clone();

        let report = profile_replay(game(), &bytes, &dir, 1, Some(6), "run".into()).unwrap();
        let samples = report.samples.as_ref().unwrap();
        assert_eq!(samples.frames, vec![1, 2, 3, 4, 5, 6]);
        assert!(
            samples
                .system_ms
                .iter()
                .all(|row| row.len() == samples.frames.len()),
            "the raw matrix stays dense over the measured frames"
        );

        assert_eq!(
            samples.system_names,
            ["path_follow", "switch_on_frame_two", "camera_rig"],
            "one column per system, in schedule order, across the rebuild"
        );
        let switch = report
            .sim
            .systems
            .iter()
            .find(|timing| timing.name == "switch_on_frame_two")
            .unwrap();
        assert!(switch.tail.is_some());
        let at = samples
            .system_names
            .iter()
            .position(|n| n == "switch_on_frame_two")
            .unwrap();
        assert!(
            samples.system_ms[at].iter().all(|&ms| ms > 0.0),
            "the column stays filled across the rebuild"
        );
    }

    #[test]
    fn tail_p99_nearest_rank() {
        // 100 distinct samples 1.0..=100.0 ms, shuffled so the worst sits mid-run.
        let mut column: Vec<f64> = (1..=100).map(f64::from).collect();
        column.swap(0, 41);
        column.swap(60, 99);
        let frames: Vec<u64> = (500..600).collect();
        let tail = tail(&column, &frames).unwrap();
        // Nearest rank: the 99th smallest of 100.
        assert_eq!(tail.p99_ms, 99.0);
        assert_eq!(tail.max_ms, 100.0);
        assert_eq!(tail.max_frame, 500 + 60);

        assert_eq!(super::tail(&[], &[]), None);
        let one = super::tail(&[2.5], &[9]).unwrap();
        assert_eq!((one.max_ms, one.p99_ms, one.max_frame), (2.5, 2.5, 9));
    }

    fn tailed(max_ms: f64, max_frame: u64) -> Option<TimingTail> {
        Some(TimingTail {
            max_ms,
            max_frame,
            p99_ms: max_ms,
        })
    }

    #[test]
    fn system_max_over_budget_is_l4005_with_frame() {
        let mut report = sample_report();
        report.sim.systems[0].tail = tailed(0.9, 412);
        report.sim.frame_total_tail = tailed(2.0, 77);
        let budget = Budget {
            frame_total_max_ms: Some(1.0),
            systems_max: BTreeMap::from([("bump".to_string(), 0.5)]),
            ..Budget::default()
        };
        let over = check_budget(&report, &budget);
        assert_eq!(over.len(), 2);
        assert!(over.iter().all(|d| d.code == code::BUDGET_EXCEEDED));
        assert!(
            over.iter().any(|d| d.message.contains("`bump`")
                && d.message.contains("frame 412")
                && d.message.contains("max")),
            "{over:?}"
        );
        assert!(
            over.iter().any(|d| d.message.contains("frame 77")),
            "{over:?}"
        );

        let roomy = Budget {
            frame_total_max_ms: Some(3.0),
            systems_max: BTreeMap::from([("bump".to_string(), 1.0)]),
            ..Budget::default()
        };
        assert!(check_budget(&report, &roomy).is_empty());
    }

    #[test]
    fn systems_max_skipped_without_tail() {
        // `sample_report` carries no tails, the shape of a live capture.
        let budget = Budget {
            frame_total_max_ms: Some(0.0),
            systems_max: BTreeMap::from([("bump".to_string(), 0.0)]),
            ..Budget::default()
        };
        assert!(check_budget(&sample_report(), &budget).is_empty());
    }

    #[test]
    fn unknown_systems_max_key_is_l4006() {
        let budget = Budget {
            systems_max: BTreeMap::from([("bmup".to_string(), 1.0)]),
            ..Budget::default()
        };
        let over = check_budget(&sample_report(), &budget);
        assert_eq!(over.len(), 1);
        assert_eq!(over[0].code, code::BUDGET_UNKNOWN_KEY);
    }
}
