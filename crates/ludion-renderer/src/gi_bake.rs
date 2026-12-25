//! The GPU bake of a world-space SH-L1 probe volume (`shaders/gi_bake.wgsl`) — sky visibility, and
//! the one-bounce radiance the same march brings back.
//!
//! One compute dispatch traces a fixed ray set from every probe through the occupancy grid
//! `voxel_bake.rs` uploads, and writes each probe's visibility as four floats — the SH DC term in
//! `.x`, the L1 vector in `.yzw`. A ray that leaves the grid contributes 1, a ray that meets an
//! occupied cell contributes 0. No light source enters *that* term; its product is a *multiplier*
//! for the ambient term, which is what keeps a zero-strength scene bit-preserving. How many rays is
//! the machine's own [`QualityParams::gi_rays`](crate::QualityParams::gi_rays), carried in
//! [`BakeInput::rays`] and uploaded to the shader — a different count re-derives the whole set
//! rather than truncating it, so it joins the cache key and rides out to the injection on
//! [`ResolvedGi::rays`].
//!
//! **Bounce.** When the authored `GiVolume.bounce` is non-zero the same walk also gathers the hit
//! cell's outgoing radiance, `albedo × (emissive + direct)`, into three more SH-L1 volumes — one per
//! colour channel, structurally identical to the visibility one. Three `Rgba16Float` textures rather
//! than one packed texture, because hardware trilinear between probes is not optional and a packed
//! axis would blend across coefficient sets. Per-probe cost is 8 B → 32 B. At `bounce == 0.0` the
//! volumes are never allocated, the fallbacks are bound, the shader's radiance work never runs, and
//! both the bake's cost and its visibility output are the visibility-only bake's exactly.
//!
//! [`GiBake`] is `ibl.rs`'s shape verbatim: a `Renderer` field built once in
//! [`crate::render::Renderer::new`], a [`GiBake::resolve`] call per `prepare_frame`, a single-entry
//! cache, and 1×1×1 fallback textures bound on a frame with no `GiVolume` so the flag — not a
//! missing binding — is what turns the feature off.
//!
//! **The light bin.** [`BakeInput::lights`] is the **static subset** — the lights on entities the
//! scene did not mark `GiDynamic` — and `gi_bin.rs` bins it over the grid's world box once per bake,
//! so the shader's per-hit direct term loops the hit cell's own slice instead of every light.
//! Conservative filing makes that byte-identical to the flat loop rather than an approximation of
//! it; the argument lives at `direct_at` in the WGSL, and
//! `a_binned_bake_and_a_degenerate_bin_write_the_same_bytes` is its gate.
//!
//! **The hit cache.** When the bounce half runs, the same march writes down which cell each of
//! [`HIT_RAYS`] strided rays hit and through which face, one packed `u32` per `(probe, k)` (layout at
//! [`HIT_FACE_SHIFT`]). Static geometry makes that answer stable between bakes, so a per-frame
//! dynamic-light pass can replay it instead of marching — and inherits this march's leak control
//! exactly, since it *is* this march's answers. It is cached and invalidated with the volumes it
//! rides beside; it is not history, but a pure function of `(grid, lattice)`.
//!
//! **Cache key.** `(grid.hash, probe_spacing, lattice count, lights_signature, bounce_enabled,
//! rays)`: the grid's own stamped content hash covers every geometric input, the spacing and count
//! are the only other things the lattice depends on, and [`lights_signature`] covers every light
//! the bounce integrates — which is the **static subset only**, so a marked light a system moves
//! never reaches the key. Two deliberate exclusions, both because the quantity is applied at
//! *sample* time and changing it re-reads the same baked volume: `normal_bias`, and `bounce`'s
//! non-zero *value* (only its zero/non-zero discriminant participates, because that is what changes
//! what is written). One more because the bake never reads it: the sun's `light_space`/`bias`,
//! which are camera-fitted and would otherwise re-bake the world on every camera move.
//!
//! The documented consequence, now for unmarked lights alone: **an unmarked light a system moves
//! invalidates the bake every frame**, exactly as an unmarked mesh a system moves invalidates the
//! voxelization. Marking the entity is what makes its motion free.
//!
//! **The hold.** A host can freeze that consequence for a live session
//! ([`Renderer::set_gi_hold`](crate::Renderer::set_gi_hold)): under a hold a key miss with a cache
//! present serves the cached volumes and sets [`GiBake::stale`], rather than dispatching — but only
//! across a *content* miss (grid, lights); a *structural* miss (probe spacing, lattice count,
//! bounce on or off, ray count) always rebakes, since those change what a bake is. It is a host
//! setting, not scene content and not a quality axis, and every one-shot path leaves it off — so a
//! golden, a replay and a `ludion render` bake exactly as they always did.
//!
//! **Format.** `Rgba16Float`, because the consumer needs hardware trilinear filtering between probes
//! and that format is filterable with no device feature requested. Precision is ample for
//! visibility (in `[0, 1]`, L1 magnitude bounded by 0.75) and HDR-capable for bounce radiance.
//!
//! **Determinism.** The ray set is a pure function of the ray index and the count, the light sum runs in the
//! pinned extract order, each probe is one invocation, and there are no atomics and no
//! cross-invocation reduction — but the accumulation is GPU float arithmetic. So this is
//! deterministic *per machine*, exactly where the IBL prefilter sits: off the bit-exact CPU tier,
//! gated by per-OS goldens. It is not a cross-platform bit-identity claim.

use std::cell::RefCell;

use bytemuck::Zeroable;
use ludion_core::codes::code;
use ludion_core::diagnostics::Diagnostic;
use ludion_core::math::glam::Vec3;
use ludion_render_graph::{Gpu, engine_limits};

use crate::cluster::packed_spot;
use crate::compute_shader::ComputeShader;
use crate::gi_bin::{BinBuild, LightBin, build_bin};
use crate::scene::{
    GiData, GiLightPoses, MAX_GI_TEXTURE_AXIS, PointLightData, SpotLightData, SunData,
    WorldVoxelGrid,
};
use crate::shader_gen::{self, GiBakeParams, Light};

/// The probe volume's format — HDR, storage-writable, and filterable without the
/// `float32-filterable` feature (see the module doc).
const PROBE_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;

/// The compute shader's workgroup size: one workgroup bakes a block of probes.
const WORKGROUP: [u32; 3] = shader_gen::GI_BAKE_BAKE_WORKGROUP_SIZE;

/// How many times the bake's wall-aware 3×3×3 tent filter runs over the finished volumes. One pass
/// leaves a visible residue of the per-probe noise the rotated ray sets make; two reach a 5×5×5
/// footprint, enough to read as a soft wash while the walls still keep their sides apart.
pub(crate) const GI_FILTER_PASSES: u32 = 2;

/// How many of a bake's rays the hit cache records per probe — the direction budget the per-frame
/// dynamic-light injection replays.
///
/// **A constant, not a quality axis**, and that is the whole distinction between it and
/// [`QualityParams::gi_rays`](crate::QualityParams::gi_rays): this number sizes the cache buffer
/// ([`hit_cache_bytes`]), so a machine's setting must not move it. What the setting moves is the
/// *stride* — slot `k` holds ray `k * (gi_rays / HIT_RAYS)` — which is why a selectable `gi_rays`
/// has to be a whole multiple of this.
///
/// **The shader's `const HIT_RAYS` is the source** (hoisted into `shader_gen`), because the dispatch
/// sizes its own writes from it. Taken **strided** rather than as a prefix: only the ray set's azimuth
/// is golden-angle distributed, while its elevation is a monotone sweep, so a contiguous prefix is a
/// polar cap and a strided subset is not.
pub(crate) const HIT_RAYS: u32 = shader_gen::HIT_RAYS;

/// The most probe-rays one bake submit carries. The OS GPU watchdog (Windows TDR, ~2 s) kills a
/// device whose single packet runs too long, and a district-sized lattice baked in one packet can
/// pass it when other processes time-slice the card. The plaza's 1.45M probes × 64 rays ≈ 93M
/// probe-rays took ~363 ms in one packet on an RTX 3090, so this budget is ~30 ms per packet there.
const BAKE_PROBE_RAYS_PER_SUBMIT: u64 = 8 << 20;

/// How many lights in the fullest bin [`BAKE_PROBE_RAYS_PER_SUBMIT`] is taken to cover: the march
/// sums a bin's lights at every hit, so a fuller bin shrinks the budget in proportion. An estimate,
/// not a measured cost.
const BAKE_LIGHTS_PER_BUDGETED_RAY: u32 = 64;

/// What the march's per-submit budget is divided by. Without bounce the march reads no light.
fn bake_ray_weight(fullest_bin: u32, bounce: bool) -> u32 {
    if bounce {
        fullest_bin.div_ceil(BAKE_LIGHTS_PER_BUDGETED_RAY).max(1)
    } else {
        1
    }
}

/// The box of probes one submit covers, each axis a multiple of `WORKGROUP`, holding at most
/// `budget / weight` probe-rays — except that it is never smaller than one workgroup.
///
/// The lattice is cut into z-slabs first. Only when the probes of one workgroup layer are over the
/// budget is the layer cut into rows in y, and then in x.
fn bake_submit_box(count: [u32; 3], rays: u32, budget: u64, weight: u32) -> [u32; 3] {
    let budget = budget / u64::from(weight);
    let [cx, cy, cz] = count;
    let [wx, wy, wz] = WORKGROUP;
    // How many of an axis's probes fit when each one costs `cost` probe-rays.
    let fit = |cost: u64| u32::try_from(budget / cost.max(1)).unwrap_or(u32::MAX);
    // `n` probes of an axis as whole workgroups, or the whole axis when they all fit.
    let along = |n: u32, len: u32, step: u32| {
        if n >= len {
            len.next_multiple_of(step)
        } else {
            (n / step * step).max(step)
        }
    };
    let rays = u64::from(rays);
    // Rounded down even where the whole axis would fit, which keeps a lattice whose layer fits
    // split in z alone, at whole layers within the budget.
    let z =
        (fit(u64::from(cx) * u64::from(cy) * rays) / wz * wz).clamp(wz, cz.next_multiple_of(wz));
    // The probes a slab holds: a lattice thinner than a workgroup costs only its own depth.
    let depth = u64::from(z.min(cz));
    let y = along(fit(u64::from(cx) * depth * rays), cy, wy);
    let x = along(fit(u64::from(y.min(cy)) * depth * rays), cx, wx);
    [x, y, z]
}

/// The march's box over `bin`: its fullest cell is the longest light list a hit sums.
fn march_submit_box(
    bin: &LightBin,
    bounce: bool,
    count: [u32; 3],
    rays: u32,
    budget: u64,
) -> [u32; 3] {
    let weight = bake_ray_weight(bin.fullest_cell(), bounce);
    bake_submit_box(count, rays, budget, weight)
}

/// The most submits of one bake in flight. Each unfinished one holds memory that grows with their
/// number, and Metal blocks a submit, without any limit, past a few thousand command buffers.
const BAKE_SUBMITS_PER_WAIT: u32 = 256;

/// Whether the bake waits for the GPU after its `submitted`th submit.
fn bake_wait_due(submitted: u32) -> bool {
    submitted.is_multiple_of(BAKE_SUBMITS_PER_WAIT)
}

/// What a bake makes of its wait: a failed poll is the bake's own failure. wgpu 30 produces none
/// for a wait without a submission index; the arm holds if that changes.
fn bake_wait_outcome(
    waited: Result<Result<(), wgpu::PollError>, Diagnostic>,
) -> Result<(), Diagnostic> {
    waited?.map_err(|error| {
        Diagnostic::new(
            code::RENDER_READBACK_FAILED,
            format!("the GI bake did not finish: the device poll failed: {error}"),
        )
        .with_help(
            "this frame was not drawn and the next one bakes again; if it recurs, check GPU driver \
             stability",
        )
    })
}

/// One bake's submits, counted across the march, the reach masks and the filter.
struct BakeSubmits {
    submitted: u32,
    /// Why the bake ended early; nothing is submitted past it.
    failed: Option<Diagnostic>,
}

impl BakeSubmits {
    fn new(failed: Option<Diagnostic>) -> BakeSubmits {
        BakeSubmits {
            submitted: 0,
            failed,
        }
    }

    /// Runs `submit`, then `wait` when one is due; `false` ends the bake.
    fn step(
        &mut self,
        submit: impl FnOnce(),
        wait: impl FnOnce() -> Result<(), Diagnostic>,
    ) -> bool {
        if self.failed.is_some() {
            return false;
        }
        submit();
        self.submitted += 1;
        if bake_wait_due(self.submitted) {
            self.failed = wait().err();
        }
        self.failed.is_none()
    }

    /// [`step`](BakeSubmits::step) on the GPU.
    fn submit(&mut self, gpu: &Gpu, commands: wgpu::CommandBuffer) -> bool {
        self.step(|| gpu.submit(commands), || bake_wait_outcome(gpu.wait()))
    }
}

/// Each submit's first probe and workgroup counts for boxes of `tile` probes over a `count`
/// lattice: z outermost, then y, then x.
fn submit_boxes(count: [u32; 3], tile: [u32; 3]) -> impl Iterator<Item = ([u32; 3], [u32; 3])> {
    let starts = move |axis: usize| (0..count[axis]).step_by(tile[axis] as usize);
    starts(2).flat_map(move |z| {
        starts(1).flat_map(move |y| {
            starts(0).map(move |x| {
                let first = [x, y, z];
                let groups = std::array::from_fn(|a| {
                    tile[a].min(count[a] - first[a]).div_ceil(WORKGROUP[a])
                });
                (first, groups)
            })
        })
    })
}

/// A packed hit word's face-code bit position — the flat cell index occupies bits 0..24, the face
/// code bits 25..27, bits 28..31 are zero:
///
/// ```text
///  31    28 27 25 24                                    0
/// +--------+-----+--------------------------------------+
/// |  0000  | face|            flat cell index           |
/// +--------+-----+--------------------------------------+
/// ```
///
/// 25 bits hold any cell the `L2103` 32 M-cell budget admits (`2^25` = 33 554 432). Face codes are
/// `0 = -X, 1 = +X, 2 = -Y, 3 = +Y, 4 = -Z, 5 = +Z`, [`HIT_FACE_BOUNDARY`], [`HIT_FACE_ESCAPED`].
///
/// The layout is stated *here*, beside the buffer that carries it, rather than only in WGSL:
/// `gi_inject.wgsl` is the reader, and `the_shader_and_the_cpu_agree_on_the_hit_cache_layout` reads
/// both sources so the three declarations cannot drift apart.
pub(crate) const HIT_FACE_SHIFT: u32 = 25;

/// Face code 6: the ray entered its hit cell by no DDA step, so the surface normal is not an axis
/// and the reader recomputes it as `-ray_direction(k)` — from `k` alone, which is why the word needs
/// no room for it.
pub(crate) const HIT_FACE_BOUNDARY: u32 = 6;

/// Face code 7: the ray escaped the grid. Escape **folds into the face code** rather than taking a
/// sentinel word — the reader is already switching on the code, and a sentinel would be a second
/// thing to test. The whole word is then `HIT_FACE_ESCAPED << HIT_FACE_SHIFT`.
pub(crate) const HIT_FACE_ESCAPED: u32 = 7;

/// Debug labels for the three per-colour-channel bounce volumes, indexed R, G, B.
const BOUNCE_LABELS: [&str; 3] = ["gi bounce r", "gi bounce g", "gi bounce b"];

/// What the per-frame injection reads of a bounce bake: the hit cache and the reachability masks.
#[derive(Clone)]
pub(crate) struct HitCache {
    /// One packed `u32` per `(probe, k)` for the first [`HIT_RAYS`] rays ([`HIT_FACE_SHIFT`] has the
    /// layout).
    pub words: wgpu::Buffer,
    /// One `u32` per probe, flat-indexed like the volumes: bit `(dx+1) + 3(dy+1) + 9(dz+1)` is set
    /// when the neighbour at offset `d` is inside the lattice and joined to the probe by free cells,
    /// measured from each probe's push-out start. Bit 13 (the probe itself) is always set. The bake's
    /// filter and the injection's filter average over exactly these neighbours.
    pub reach: wgpu::Buffer,
}

/// The resolved probe volumes for one frame: the views the mesh pass binds, plus the two vec4s
/// that place them.
pub(crate) struct ResolvedGi {
    /// The baked SH-L1 visibility volume, or the 1×1×1 fallback on a frame with no `GiVolume`.
    pub probes: wgpu::TextureView,
    /// The baked SH-L1 bounce volumes in R, G, B order, or the 1×1×1 fallbacks on a frame that
    /// baked no bounce (no `GiVolume`, or one authored at `bounce: 0.0`).
    pub bounce: [wgpu::TextureView; 3],
    /// `[origin.x, origin.y, origin.z, flag]` — the sampling origin (half a probe before probe 0,
    /// see [`probe_sampling`]) and whether the volume holds a real bake (`1.0`) or the fallback
    /// (`0.0`).
    pub origin: [f32; 4],
    /// `[1/(count·spacing) per axis, normal_bias]` — what turns a world position into a `[0, 1]`
    /// sample coordinate with probes at texel centres ([`probe_sampling`]), and the sample-time normal
    /// offset.
    pub scale: [f32; 4],
    /// The bake's hit cache — one packed `u32` per `(probe, k)` for the first [`HIT_RAYS`] rays
    /// ([`HIT_FACE_SHIFT`] has the layout) — or `None` on a frame that baked no bounce.
    ///
    /// Handed out here because this is where a resolved frame's GI resources live; `gi_inject.rs`'s
    /// per-frame pass is its one reader, and binds it exactly as it was written.
    pub hits: Option<HitCache>,
    /// How many rays the bake behind [`hits`](ResolvedGi::hits) actually traced, or `0` on a frame
    /// that baked nothing.
    ///
    /// It travels *with* the cache rather than being read a second time from the machine's
    /// [`QualityParams`](crate::QualityParams), because the injection replays these words and
    /// re-derives each slot's direction by dividing by the count — and the ray set is re-derived at
    /// every count, so dividing by a different one reconstructs directions the march never took. One
    /// value, handed from the writer to the reader.
    pub rays: u32,
}

/// Everything one bake needs, gathered so the absent case is a single `Option` rather than several
/// that could disagree.
pub(crate) struct BakeInput<'a> {
    /// The voxelization the rays march through — its origin, cell size and stamped hash.
    pub grid: &'a WorldVoxelGrid,
    /// The frame's render origin. Everything else here is in world space; only the sampling
    /// transform handed back is in the frame's.
    pub origin: Vec3,
    /// The authored knobs and the probe lattice `ludion-engine` sized from `grid`.
    pub gi: &'a GiData,
    /// `voxel_bake.rs`'s per-cell albedo texture for `grid` — the `albedo` of `L_out`.
    pub albedo: &'a wgpu::Texture,
    /// `voxel_bake.rs`'s emissive/occupancy texture for `grid` (`r` = emissive, `g` = occupancy).
    pub occupancy: &'a wgpu::Texture,
    /// The **static** lights — every light whose entity carries no `GiDynamic` marker — in
    /// `ludion-engine`'s ascending-`EntityId` extract order, which is also the bake's float
    /// summation order. [`static_lights`] is the one filter that produces this, and callers apply it
    /// rather than passing `scene.lights`: a marked light is injected per frame, so letting one
    /// reach here would both double-count it and put its per-frame motion in the cache key.
    pub lights: &'a [PointLightData],
    /// The **static** spots, in `ludion-engine`'s extract order, filtered by the caller with
    /// [`static_spots`] exactly as [`lights`](Self::lights) is with [`static_lights`]. The bake
    /// appends them after the points in its light array, and so in its float summation order.
    pub spots: &'a [SpotLightData],
    /// The scene's single directional sun, or `None`. Only its direction and premultiplied colour
    /// are read; the shadow map's `light_space`/`bias` are the render pass's business.
    pub sun: Option<&'a SunData>,
    /// Rays traced per probe — the machine's [`QualityParams::gi_rays`](crate::QualityParams), and
    /// the one input here that is a *host* setting rather than scene content.
    ///
    /// It is part of the cache key, because a different count re-derives every direction rather than
    /// truncating the set: two counts' volumes are not comparable, and a bake held over from another
    /// count would be a stale volume, not a coarser one.
    pub rays: u32,
}

/// One finished bake: the visibility volume, plus the bounce trio and the hit cache when the scene
/// asked for bounce.
#[derive(Clone)]
struct Baked {
    probes: wgpu::Texture,
    bounce: Option<[wgpu::Texture; 3]>,
    /// `Some` exactly when `bounce` is — the cache rides the same discriminant, because its only
    /// consumer is the dynamic half of the bounce term.
    hits: Option<wgpu::Buffer>,
    /// The per-probe neighbour-reachability masks, always present (4 B/probe): the injection's
    /// filter reads them beside the hit cache. See [`HitCache::reach`].
    reach: wgpu::Buffer,
    /// The ray count this bake's march traced — what `hits` is only meaningful at.
    rays: u32,
    /// The probe lattice this bake was sized for; `hits` and every volume are exactly this big.
    count: [u32; 3],
}

/// One baked probe volume set, keyed by everything the bake read. The textures rather than views, so
/// a test can copy them back; the sampling views are per-frame handles, which cost nothing beside
/// the buffers and bind groups `prepare_frame` already builds.
struct Cached {
    grid_hash: u64,
    spacing_bits: u32,
    lights_signature: u64,
    bounce_enabled: bool,
    baked: Baked,
}

/// What one blocking readback of the probe volumes yields — the `ludion render --dump-gi` payload's
/// material.
pub struct GiReadback {
    /// Every probe's visibility SH-L1, flat-indexed `x + count.x·(y + count.y·z)`.
    pub visibility: Vec<[f32; 4]>,
    /// Every probe's bounce **DC term** as linear RGB, in the same flat order, or `None` when the
    /// scene baked no bounce. The L1 bands are deliberately not read back: the sheet draws the DC
    /// term, and reading three more volumes to display nothing is cost with no reader.
    pub bounce: Option<Vec<[f32; 3]>>,
    /// Every probe's **injected** DC irradiance as linear RGB, same flat order, or `None` when the
    /// scene schedules no `gi_inject` pass (`gi_inject::scheduled_lattice`'s three content gates —
    /// no `GiVolume`, `bounce: 0.0`, or no `GiDynamic`-marked light; the CLI dumps at `FULL`
    /// quality, so the machine's own switch is never the reason here). Filled by
    /// `Renderer::read_gi_probes`, not by `GiBake::resolve_and_read` — `dynamic` volumes carry no
    /// cache of their own to report (`gi_inject::GiInject` recomputes whole every
    /// dispatch), unlike [`bake_cached`](GiReadback::bake_cached).
    pub dynamic: Option<Vec<[f32; 3]>>,
    /// Whether this readback's **static** bake was a cache hit (`true`, the renderer's single-entry
    /// cache already held it) or a fresh bake (`false`) — the `--dump-gi` header's "is something
    /// thrashing the bake" signal (`Plan/gi-wave3-dynamic-injection.md` §3.1: an *unmarked* light a
    /// system moves invalidates the bake every frame it moves in; a `GiDynamic`-marked one never
    /// reaches the cache key at all). A one-shot CLI dump always starts from an empty renderer, so
    /// this reads `false` on every invocation — still the honest answer, not a vacuous one: it is
    /// what a live game's first frame reports too, and what a hand-run second call over the same
    /// `Renderer` would show flip to `true`.
    pub bake_cached: bool,
}

/// The GI bake: the compute pipeline, the 1×1×1 fallback volumes, and the single-entry cache.
pub(crate) struct GiBake {
    pipeline: wgpu::ComputePipeline,
    /// The `smooth_probes` entry of the same module: the wall-aware tent filter run over the
    /// finished volumes ([`GI_FILTER_PASSES`] times) before they are cached.
    filter_pipeline: wgpu::ComputePipeline,
    /// The `reach` entry: writes each probe's neighbour-reachability mask, which the filter here and
    /// the injection's own filter both read.
    reach_pipeline: wgpu::ComputePipeline,
    /// Bound on a frame with no `GiVolume` — valid to bind, never sampled (the flag is off).
    fallback: wgpu::TextureView,
    /// Bound on a frame that baked no bounce, in both roles at once: the compute pass's storage
    /// targets (nothing writes them — the shader's stores are behind the same flag) and the mesh
    /// pass's sampled bindings. One 1×1×1 texture per channel rather than one shared three ways, so
    /// no bind group ever aliases a writable storage binding.
    bounce_fallback: [wgpu::TextureView; 3],
    /// Bound in the hit cache's slot on a bake that writes none (wgpu rejects a zero-sized storage
    /// binding). One word, never written — the shader's cache stores sit behind the bounce flag.
    hits_fallback: wgpu::Buffer,
    cache: RefCell<Option<Cached>>,
    /// Whether a host is holding the baked baseline: a content miss (grid, lights) with a cache
    /// present then serves the cached volumes and reports staleness instead of dispatching; a
    /// structural miss (spacing, lattice count, bounce, ray count) always rebakes. Session state a
    /// *host* sets ([`Renderer::set_gi_hold`](crate::Renderer::set_gi_hold)), never scene content and
    /// never a [`Quality`](crate::Quality) axis — it changes nothing about what a bake *is*, only
    /// whether one runs, and every one-shot path leaves it `false`.
    hold: bool,
    /// Whether the last [`bake_or_cached`](GiBake::bake_or_cached) served a cached bake for a key it
    /// was not baked under. Recomputed on every call, never latched: a world that returns to the held
    /// baseline matches the key again and is honestly not stale.
    stale: std::cell::Cell<bool>,
    /// **Test-only.** Counts completed dispatches — the proof a cache hit skips the bake entirely
    /// rather than merely reproducing the same volume (`voxel_bake.rs`'s `uploads` precedent).
    #[cfg(test)]
    bakes: std::cell::Cell<u32>,
    /// **Test-only.** Which light bin the next bake builds — the seam the conformance oracle needs
    /// to bake one scene through this exact shader both binned and degenerate. It does not exist
    /// outside `cfg(test)`: the degenerate bin is an oracle, never a shipping mode.
    #[cfg(test)]
    bin_build: std::cell::Cell<BinBuild>,
    /// **Test-only.** Overrides [`BAKE_PROBE_RAYS_PER_SUBMIT`] so the split oracle can bake one
    /// scene as a single submit and as many. Absent from a shipping build.
    #[cfg(test)]
    submit_budget: std::cell::Cell<Option<u64>>,
    /// **Test-only.** Overrides [`GI_FILTER_PASSES`]: the raw-march tests bake with `0` to read the
    /// march's own values.
    #[cfg(test)]
    filter_passes: std::cell::Cell<Option<u32>>,
}

impl GiBake {
    /// Builds the compute pipeline and the fallback volume.
    pub(crate) fn new(gpu: &Gpu) -> GiBake {
        let device = gpu.device();
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("gi bake"),
            source: wgpu::ShaderSource::Wgsl(ComputeShader::GiBake.composed().into()),
        });
        // The auto-derived layout is what makes the occupancy binding legal: wgpu infers a sampled
        // float texture's `filterable` from whether the entry point pairs it with a sampler, and the
        // trace only ever `textureLoad`s — so the non-filterable `Rg32Float` the voxel upload uses
        // satisfies the layout with no device feature and no hand-written BGL. Pairing that texture
        // with a sampler in the shader would break this, not merely change it.
        let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("gi bake"),
            layout: None,
            module: &module,
            entry_point: Some("bake"),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
            cache: None,
        });

        let filter_pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("gi bake filter"),
            layout: None,
            module: &module,
            entry_point: Some("smooth_probes"),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
            cache: None,
        });

        let reach_pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("gi bake reach"),
            layout: None,
            module: &module,
            entry_point: Some("reach"),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
            cache: None,
        });

        GiBake {
            pipeline,
            filter_pipeline,
            reach_pipeline,
            fallback: fallback_volume(device, "gi fallback volume"),
            bounce_fallback: std::array::from_fn(|c| fallback_volume(device, BOUNCE_LABELS[c])),
            hits_fallback: device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("gi hit cache fallback"),
                size: std::mem::size_of::<u32>() as u64,
                usage: wgpu::BufferUsages::STORAGE,
                mapped_at_creation: false,
            }),
            cache: RefCell::new(None),
            hold: false,
            stale: std::cell::Cell::new(false),
            #[cfg(test)]
            bakes: std::cell::Cell::new(0),
            #[cfg(test)]
            bin_build: std::cell::Cell::new(BinBuild::Culled),
            #[cfg(test)]
            submit_budget: std::cell::Cell::new(None),
            #[cfg(test)]
            filter_passes: std::cell::Cell::new(None),
        }
    }

    /// The fallback volumes with the flag off: what a frame with no GI samples.
    fn unlit(&self) -> ResolvedGi {
        ResolvedGi {
            probes: self.fallback.clone(),
            bounce: self.bounce_fallback.clone(),
            origin: [0.0; 4],
            scale: [0.0; 4],
            hits: None,
            rays: 0,
        }
    }

    /// [`resolve`](GiBake::resolve) for a derived frame (a secondary view) that may draw without GI: with
    /// no input it returns the fallbacks and leaves the main frame's cached bake alone.
    pub(crate) fn resolve_keeping(&self, gpu: &Gpu, input: Option<BakeInput<'_>>) -> ResolvedGi {
        match input {
            Some(_) => self.resolve(gpu, input),
            None => self.unlit(),
        }
    }

    /// Resolves the probe volumes for this frame. `None` (no `GiVolume`, or a scene with no geometry
    /// to place probes around) drops the cached volumes and returns the fallbacks with a zero flag.
    /// `Some` bakes on a cache miss and returns the volumes with the flag on.
    pub(crate) fn resolve(&self, gpu: &Gpu, input: Option<BakeInput<'_>>) -> ResolvedGi {
        let Some(input) = input else {
            *self.cache.borrow_mut() = None;
            // Nothing baked is nothing held back: a frame with no `GiVolume` reports no staleness
            // whatever the lever says, so the flag never survives GI being switched off.
            self.stale.set(false);
            return self.unlit();
        };

        // A bake that failed still has every resource the frame's passes expect, unfinished, so
        // the frame is refused rather than drawn from them.
        let (baked, _, failed) = self.bake_or_cached(gpu, &input);
        if let Some(failed) = failed {
            gpu.fail_frame(failed);
        }
        let (sample_origin, sample_scale) = probe_sampling(input.gi);
        let sample_origin = (Vec3::from(sample_origin) - input.origin).to_array();
        ResolvedGi {
            probes: probe_view(&baked.probes, "gi probe view"),
            bounce: match &baked.bounce {
                Some(volumes) => std::array::from_fn(|c| probe_view(&volumes[c], BOUNCE_LABELS[c])),
                None => self.bounce_fallback.clone(),
            },
            origin: [sample_origin[0], sample_origin[1], sample_origin[2], 1.0],
            scale: [
                sample_scale[0],
                sample_scale[1],
                sample_scale[2],
                input.gi.normal_bias,
            ],
            hits: baked.hits.clone().map(|words| HitCache {
                words,
                reach: baked.reach.clone(),
            }),
            // What the served bake traced, not what was asked for: a held bake is only ever
            // served across a content miss, so the two agree, but the bake is the authority.
            rays: baked.rays,
        }
    }

    /// [`resolve`](GiBake::resolve)'s cache-hit-or-bake core, extracted so a debug readback
    /// (`ludion render --dump-gi`) can get the baked **textures** themselves rather than just
    /// sampling views — [`resolve`] never hands a texture out, only views built from them.
    ///
    /// Returns whether this call was a cache **hit** (`true`) or paid for a fresh bake (`false`) —
    /// [`resolve`](GiBake::resolve)'s real-frame path discards it (a frame does not narrate its own
    /// cache), but [`resolve_and_read`](GiBake::resolve_and_read) carries it into
    /// [`GiReadback::bake_cached`], the `--dump-gi` header's "is something thrashing the bake"
    /// signal (`Plan/gi-wave3-dynamic-injection.md` §3.1, §10).
    ///
    /// The last value is why a bake ended early; such a bake is not cached.
    fn bake_or_cached(
        &self,
        gpu: &Gpu,
        input: &BakeInput<'_>,
    ) -> (Baked, bool, Option<Diagnostic>) {
        let (grid_hash, spacing_bits) = (input.grid.hash, input.gi.probe_spacing.to_bits());
        let signature = lights_signature(input.lights, input.spots, input.sun);
        let bounce_enabled = input.gi.bounce > 0.0;
        // Structural inputs change what a bake *is* (its lattice, its ray set, whether it carries
        // bounce and a hit cache), so no hold may serve across them: `gi_inject` schedules from the
        // live bounce and count and needs a hit cache sized for that lattice. Content inputs (the
        // grid, the lights) only change what the volumes hold, so a held bake can stand in.
        let structural_match = |c: &Cached| {
            c.spacing_bits == spacing_bits
                && c.bounce_enabled == bounce_enabled
                && c.baked.rays == input.rays
                && c.baked.count == input.gi.count
        };
        let hit = self
            .cache
            .borrow()
            .as_ref()
            .filter(|c| {
                structural_match(c) && c.grid_hash == grid_hash && c.lights_signature == signature
            })
            .map(|c| c.baked.clone());
        match hit {
            Some(baked) => {
                self.stale.set(false);
                (baked, true, None)
            }
            None => {
                // Under a hold, a *content* miss with a cache present serves the volumes that cache
                // holds and reports staleness rather than paying the dispatch — the whole point of
                // the lever, since a live session's every unmarked mover writes a new key. A
                // structural miss always rebakes, and so does the first-ever bake: there is nothing
                // to serve, and an unlit frame is a worse answer than a stale one.
                if self.hold
                    && let Some(cached) = self.cache.borrow().as_ref()
                    && structural_match(cached)
                {
                    self.stale.set(true);
                    return (cached.baked.clone(), true, None);
                }
                self.stale.set(false);
                let (baked, failed) = self.bake(gpu, input, bounce_enabled);
                if failed.is_none() {
                    *self.cache.borrow_mut() = Some(Cached {
                        grid_hash,
                        spacing_bits,
                        lights_signature: signature,
                        bounce_enabled,
                        baked: baked.clone(),
                    });
                }
                (baked, false, failed)
            }
        }
    }

    /// **Debug readback** (`ludion render --dump-gi`): bakes (or reuses the cache for) `input`'s
    /// probe volumes exactly as a real frame's [`resolve`](GiBake::resolve) would, then reads them
    /// back to the CPU — flat-indexed `x + count.x·(y + count.y·z)`, [`WorldVoxelGrid`]'s own flat
    /// order. Blocking: a debug dump has no non-stalling path to be on.
    ///
    /// [`GiReadback::dynamic`] is left `None` here — the dynamic term is a different pass with a
    /// different (non-)caching story (`gi_inject.rs`'s own readback), and this module has no
    /// `GiInject` to run it with. `Renderer::read_gi_probes` is what fills it in, over exactly this
    /// `GiReadback`.
    ///
    /// # Errors
    /// `L2005` if a staging buffer cannot be mapped or the bake's poll fails; `L2013` if the GPU
    /// stopped finishing work.
    pub(crate) fn resolve_and_read(
        &self,
        gpu: &Gpu,
        input: &BakeInput<'_>,
    ) -> Result<GiReadback, Diagnostic> {
        let (baked, bake_cached, failed) = self.bake_or_cached(gpu, input);
        if let Some(failed) = failed {
            return Err(failed);
        }
        let visibility = read_probe_texture(gpu, &baked.probes)?;
        let bounce = match &baked.bounce {
            None => None,
            Some(volumes) => {
                // The DC term of each channel is that volume's `.x`; the L1 bands stay on the GPU.
                let mut channels = Vec::with_capacity(3);
                for volume in volumes {
                    channels.push(read_probe_texture(gpu, volume)?);
                }
                Some(
                    (0..visibility.len())
                        .map(|i| std::array::from_fn(|c| channels[c][i][0]))
                        .collect(),
                )
            }
        };
        Ok(GiReadback {
            visibility,
            bounce,
            dynamic: None,
            bake_cached,
        })
    }

    /// Runs the bake for `input`, returning the finished probe volumes. The bounce trio rides the
    /// same dispatches, because it comes off the same march.
    ///
    /// The lattice is submitted in boxes of at most [`BAKE_PROBE_RAYS_PER_SUBMIT`] probe-rays
    /// ([`bake_submit_box`]; fewer under a crowded light bin), one encoder and one submit each, so
    /// that no single GPU packet outlasts the OS watchdog. Each probe is one independent invocation
    /// that writes only its own texels and hit-cache words, so the box a probe runs in cannot
    /// change its bytes.
    ///
    /// The lattice's size is an invariant, not a runtime branch: `ludion-engine`'s `probe_lattice`
    /// caps every axis at [`MAX_GI_TEXTURE_AXIS`] and reports `L2105` before the renderer is handed
    /// a count, so an oversized volume cannot reach here. Skipping the bake instead would leave a
    /// scene that authored and validated a `GiVolume` silently unlit.
    fn bake(
        &self,
        gpu: &Gpu,
        input: &BakeInput<'_>,
        bounce_enabled: bool,
    ) -> (Baked, Option<Diagnostic>) {
        #[cfg(test)]
        self.bakes.set(self.bakes.get() + 1);

        let device = gpu.device();
        let [cx, cy, cz] = input.gi.count;
        // The stride the shader derives is `rays / HIT_RAYS`; a fractional one would file the cached
        // slots into a polar cap. `ludion-engine`'s `L0016` refuses such a count before a host can
        // set it, and every shipped preset satisfies it (`every_presets_gi_axes_satisfy_their_own_
        // constraints`), so this is the invariant restated where the dispatch depends on it.
        debug_assert!(
            input.rays >= HIT_RAYS && input.rays.is_multiple_of(HIT_RAYS),
            "gi_rays {} must be a positive whole multiple of the {HIT_RAYS}-slot hit cache",
            input.rays,
        );
        debug_assert!(
            cx.max(cy).max(cz) <= MAX_GI_TEXTURE_AXIS,
            "probe lattice {cx}x{cy}x{cz} exceeds the {MAX_GI_TEXTURE_AXIS}-texel GI axis cap that \
             ludion-engine's `probe_lattice` enforces as L2105",
        );
        let size = wgpu::Extent3d {
            width: cx,
            height: cy,
            depth_or_array_layers: cz,
        };
        let texture = probe_volume(device, "gi probe volume", size);
        let bounce = bounce_enabled
            .then(|| std::array::from_fn(|c| probe_volume(device, BOUNCE_LABELS[c], size)));

        let storage_view = probe_view(&texture, "gi probe storage");
        let bounce_views: [wgpu::TextureView; 3] = match &bounce {
            Some(volumes) => std::array::from_fn(|c| probe_view(&volumes[c], BOUNCE_LABELS[c])),
            None => self.bounce_fallback.clone(),
        };

        // The light array the shader sums, premultiplied into `mesh.wgsl`'s own `Light` — the same
        // convention, so the bounce is consistent with the light the player sees.
        let mut lights: Vec<Light> = input
            .lights
            .iter()
            .map(premultiplied)
            .chain(input.spots.iter().map(packed_spot))
            .collect();
        let light_count = lights.len() as u32;

        // The world-space bin over exactly that array, built before the padding below so a bin index
        // can only ever address a real light.
        #[cfg(not(test))]
        let bin_build = BinBuild::Culled;
        // Under `cfg(test)` only, the conformance oracle can point this at the degenerate bin and
        // bake the same scene both ways through this same shader. A shipping build has no such
        // switch: the line above is then the only one that exists.
        #[cfg(test)]
        let bin_build = self.bin_build.get();
        let bin = build_bin(input.grid, input.grid.origin, &lights, bin_build);

        #[cfg(not(test))]
        let budget = BAKE_PROBE_RAYS_PER_SUBMIT;
        #[cfg(test)]
        let budget = self
            .submit_budget
            .get()
            .unwrap_or(BAKE_PROBE_RAYS_PER_SUBMIT);
        let march = march_submit_box(&bin, bounce_enabled, input.gi.count, input.rays, budget);

        // wgpu rejects a zero-sized buffer binding, and naga sizes a runtime array as exactly one
        // element; an empty scene uploads a single zeroed light the shader never reaches, because
        // every bin cell's count is 0.
        if lights.is_empty() {
            lights.push(Light::zeroed());
        }
        let mut bin_indices = bin.indices;
        if bin_indices.is_empty() {
            bin_indices.push(0);
        }

        let (sun_dir, sun_color) = match input.sun {
            Some(sun) => (
                [sun.direction.x, sun.direction.y, sun.direction.z, 1.0],
                [sun.color.x, sun.color.y, sun.color.z, 0.0],
            ),
            None => ([0.0; 4], [0.0; 4]),
        };
        let mut params = GiBakeParams {
            grid: [
                input.grid.origin.x,
                input.grid.origin.y,
                input.grid.origin.z,
                input.grid.cell_size,
            ],
            probe: [
                input.gi.origin.x,
                input.gi.origin.y,
                input.gi.origin.z,
                input.gi.probe_spacing,
            ],
            counts: [cx, cy, cz, light_count],
            flags: [u32::from(bounce_enabled), input.rays, 0, 0],
            sun_dir,
            sun_color,
            bin: bin.params,
            offset: [0; 4],
        };
        let (lights_buf, bin_table_buf, bin_indices_buf) = {
            use wgpu::util::DeviceExt;
            let storage = |label: &str, contents: &[u8]| {
                device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some(label),
                    contents,
                    usage: wgpu::BufferUsages::STORAGE,
                })
            };
            (
                storage("gi bake lights", bytemuck::cast_slice(&lights)),
                storage("gi bake bin table", bytemuck::cast_slice(&bin.table)),
                storage("gi bake bin indices", bytemuck::cast_slice(&bin_indices)),
            )
        };

        // The hit cache: one word per (probe, ray-prefix entry), allocated only when the bounce half
        // runs and written whole by the dispatch below. `COPY_SRC` so a test can read it back.
        let hits = bounce_enabled.then(|| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("gi hit cache"),
                size: hit_cache_bytes(input.gi.count),
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
                mapped_at_creation: false,
            })
        });
        let voxel_view = |texture: &wgpu::Texture, label: &str| {
            texture.create_view(&wgpu::TextureViewDescriptor {
                label: Some(label),
                dimension: Some(wgpu::TextureViewDimension::D3),
                ..Default::default()
            })
        };
        let occupancy_view = voxel_view(input.occupancy, "gi bake occupancy");
        let albedo_view = voxel_view(input.albedo, "gi bake albedo");

        let bind_for = |params_buf: &wgpu::Buffer| {
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("gi bake"),
                layout: &self
                    .pipeline
                    .get_bind_group_layout(shader_gen::BAKE_PARAMS_GROUP),
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: shader_gen::BAKE_PARAMS_BINDING,
                        resource: params_buf.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: shader_gen::OCCUPANCY_BINDING,
                        resource: wgpu::BindingResource::TextureView(&occupancy_view),
                    },
                    wgpu::BindGroupEntry {
                        binding: shader_gen::PROBES_OUT_BINDING,
                        resource: wgpu::BindingResource::TextureView(&storage_view),
                    },
                    wgpu::BindGroupEntry {
                        binding: shader_gen::BAKE_ALBEDO_BINDING,
                        resource: wgpu::BindingResource::TextureView(&albedo_view),
                    },
                    wgpu::BindGroupEntry {
                        binding: shader_gen::BAKE_LIGHT_LIST_BINDING,
                        resource: lights_buf.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: shader_gen::BOUNCE_R_OUT_BINDING,
                        resource: wgpu::BindingResource::TextureView(&bounce_views[0]),
                    },
                    wgpu::BindGroupEntry {
                        binding: shader_gen::BOUNCE_G_OUT_BINDING,
                        resource: wgpu::BindingResource::TextureView(&bounce_views[1]),
                    },
                    wgpu::BindGroupEntry {
                        binding: shader_gen::BOUNCE_B_OUT_BINDING,
                        resource: wgpu::BindingResource::TextureView(&bounce_views[2]),
                    },
                    wgpu::BindGroupEntry {
                        binding: shader_gen::BAKE_BIN_TABLE_BINDING,
                        resource: bin_table_buf.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: shader_gen::BAKE_BIN_INDICES_BINDING,
                        resource: bin_indices_buf.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: shader_gen::BAKE_HIT_CACHE_BINDING,
                        resource: hits
                            .as_ref()
                            .unwrap_or(&self.hits_fallback)
                            .as_entire_binding(),
                    },
                ],
            })
        };

        let mut submits = BakeSubmits::new(gpu.stall());
        for ([x, y, z], groups) in submit_boxes(input.gi.count, march) {
            params.offset = [x, y, z, 0];
            let params_buf = {
                use wgpu::util::DeviceExt;
                device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("gi bake params"),
                    contents: bytemuck::bytes_of(&params),
                    usage: wgpu::BufferUsages::UNIFORM,
                })
            };
            let bind = bind_for(&params_buf);
            let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("gi bake"),
            });
            {
                let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                    label: Some("gi bake"),
                    timestamp_writes: None,
                });
                pass.set_pipeline(&self.pipeline);
                pass.set_bind_group(shader_gen::BAKE_PARAMS_GROUP, &bind, &[]);
                pass.dispatch_workgroups(groups[0], groups[1], groups[2]);
            }
            if !submits.submit(gpu, encoder.finish()) {
                break;
            }
        }

        #[cfg(not(test))]
        let passes = GI_FILTER_PASSES;
        #[cfg(test)]
        let passes = self.filter_passes.get().unwrap_or(GI_FILTER_PASSES);
        // The reach mask and the filter read no light.
        let tile = bake_submit_box(input.gi.count, input.rays, budget, 1);
        let reach = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("gi reach"),
            size: u64::from(cx) * u64::from(cy) * u64::from(cz) * 4,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        self.write_reach(
            gpu,
            &mut submits,
            &params,
            &occupancy_view,
            &reach,
            input.gi.count,
            tile,
        );
        let (texture, bounce) = self.smooth(
            gpu,
            &mut submits,
            &params,
            &reach,
            input.gi.count,
            tile,
            passes,
            (texture, bounce),
        );

        let baked = Baked {
            probes: texture,
            bounce,
            hits,
            reach,
            rays: input.rays,
            count: input.gi.count,
        };
        (baked, submits.failed)
    }

    /// Dispatches the `reach` entry over the lattice, one submit per `tile` box: one
    /// neighbour-reachability mask per probe into `reach`. `params` is the bake's own uniform
    /// (`offset` is overwritten per submit).
    #[allow(clippy::too_many_arguments)]
    fn write_reach(
        &self,
        gpu: &Gpu,
        submits: &mut BakeSubmits,
        params: &GiBakeParams,
        occupancy_view: &wgpu::TextureView,
        reach: &wgpu::Buffer,
        count: [u32; 3],
        tile: [u32; 3],
    ) {
        let device = gpu.device();
        let mut params = *params;
        for ([x, y, z], groups) in submit_boxes(count, tile) {
            params.offset = [x, y, z, 0];
            let params_buf = {
                use wgpu::util::DeviceExt;
                device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("gi bake reach params"),
                    contents: bytemuck::bytes_of(&params),
                    usage: wgpu::BufferUsages::UNIFORM,
                })
            };
            let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("gi bake reach"),
                layout: &self
                    .reach_pipeline
                    .get_bind_group_layout(shader_gen::BAKE_PARAMS_GROUP),
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: shader_gen::BAKE_PARAMS_BINDING,
                        resource: params_buf.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: shader_gen::OCCUPANCY_BINDING,
                        resource: wgpu::BindingResource::TextureView(occupancy_view),
                    },
                    wgpu::BindGroupEntry {
                        binding: shader_gen::BAKE_REACH_BINDING,
                        resource: reach.as_entire_binding(),
                    },
                ],
            });
            let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("gi bake reach"),
            });
            {
                let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                    label: Some("gi bake reach"),
                    timestamp_writes: None,
                });
                pass.set_pipeline(&self.reach_pipeline);
                pass.set_bind_group(shader_gen::BAKE_PARAMS_GROUP, &bind, &[]);
                pass.dispatch_workgroups(groups[0], groups[1], groups[2]);
            }
            if !submits.submit(gpu, encoder.finish()) {
                break;
            }
        }
    }

    /// Runs the wall-aware tent filter `passes` times over a visibility volume and its optional
    /// bounce volumes, ping-ponging into a scratch set, and returns the set holding the result (the
    /// inputs for an even count, the scratch for an odd one). `params` is the bake's own uniform
    /// (`flags[0]` = bounce on, `offset` is overwritten per submit); the filter submits one `tile`
    /// box at a time.
    #[allow(clippy::too_many_arguments)]
    fn smooth(
        &self,
        gpu: &Gpu,
        submits: &mut BakeSubmits,
        params: &GiBakeParams,
        reach: &wgpu::Buffer,
        count: [u32; 3],
        tile: [u32; 3],
        passes: u32,
        volumes: (wgpu::Texture, Option<[wgpu::Texture; 3]>),
    ) -> (wgpu::Texture, Option<[wgpu::Texture; 3]>) {
        if passes == 0 {
            return volumes;
        }
        let device = gpu.device();
        let [cx, cy, cz] = count;
        let size = wgpu::Extent3d {
            width: cx,
            height: cy,
            depth_or_array_layers: cz,
        };
        let scratch = (
            probe_volume(device, "gi probe volume filter", size),
            volumes
                .1
                .as_ref()
                .map(|_| std::array::from_fn(|c| probe_volume(device, BOUNCE_LABELS[c], size))),
        );
        let (mut src, mut dst) = (volumes, scratch);
        let mut params = *params;
        for _ in 0..passes {
            let src_vis = probe_view(&src.0, "gi filter vis in");
            let dst_vis = probe_view(&dst.0, "gi filter vis out");
            // A texture is never both read and written in one dispatch, so with no bounce the
            // sampled inputs and the (never written) storage outputs are different fallbacks.
            let src_bounce: [wgpu::TextureView; 3] = match &src.1 {
                Some(v) => std::array::from_fn(|c| probe_view(&v[c], BOUNCE_LABELS[c])),
                None => std::array::from_fn(|_| self.fallback.clone()),
            };
            let dst_bounce: [wgpu::TextureView; 3] = match &dst.1 {
                Some(v) => std::array::from_fn(|c| probe_view(&v[c], BOUNCE_LABELS[c])),
                None => self.bounce_fallback.clone(),
            };
            for ([x, y, z], groups) in submit_boxes(count, tile) {
                params.offset = [x, y, z, 0];
                let params_buf = {
                    use wgpu::util::DeviceExt;
                    device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                        label: Some("gi bake filter params"),
                        contents: bytemuck::bytes_of(&params),
                        usage: wgpu::BufferUsages::UNIFORM,
                    })
                };
                let view = |binding, resource| wgpu::BindGroupEntry { binding, resource };
                let tex = wgpu::BindingResource::TextureView;
                let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("gi bake filter"),
                    layout: &self
                        .filter_pipeline
                        .get_bind_group_layout(shader_gen::BAKE_PARAMS_GROUP),
                    entries: &[
                        view(
                            shader_gen::BAKE_PARAMS_BINDING,
                            params_buf.as_entire_binding(),
                        ),
                        view(shader_gen::PROBES_OUT_BINDING, tex(&dst_vis)),
                        view(shader_gen::BOUNCE_R_OUT_BINDING, tex(&dst_bounce[0])),
                        view(shader_gen::BOUNCE_G_OUT_BINDING, tex(&dst_bounce[1])),
                        view(shader_gen::BOUNCE_B_OUT_BINDING, tex(&dst_bounce[2])),
                        view(shader_gen::FILTER_VIS_IN_BINDING, tex(&src_vis)),
                        view(shader_gen::FILTER_R_IN_BINDING, tex(&src_bounce[0])),
                        view(shader_gen::FILTER_G_IN_BINDING, tex(&src_bounce[1])),
                        view(shader_gen::FILTER_B_IN_BINDING, tex(&src_bounce[2])),
                        view(shader_gen::BAKE_REACH_BINDING, reach.as_entire_binding()),
                    ],
                });
                let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                    label: Some("gi bake filter"),
                });
                {
                    let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                        label: Some("gi bake filter"),
                        timestamp_writes: None,
                    });
                    pass.set_pipeline(&self.filter_pipeline);
                    pass.set_bind_group(shader_gen::BAKE_PARAMS_GROUP, &bind, &[]);
                    pass.dispatch_workgroups(groups[0], groups[1], groups[2]);
                }
                if !submits.submit(gpu, encoder.finish()) {
                    break;
                }
            }
            std::mem::swap(&mut src, &mut dst);
        }
        src
    }

    /// Holds (or releases) the baked baseline — see [`hold`](GiBake::hold).
    pub(crate) fn set_hold(&mut self, hold: bool) {
        self.hold = hold;
    }

    /// Whether the last resolve served a held bake for a key it was not baked under.
    pub(crate) fn stale(&self) -> bool {
        self.stale.get()
    }

    /// **Test-only.** How many dispatches have actually run.
    #[cfg(test)]
    pub(crate) fn bake_count(&self) -> u32 {
        self.bakes.get()
    }

    /// **Test-only.** The cached visibility volume, or `None` with nothing baked — the seam the
    /// readback assertions copy from.
    #[cfg(test)]
    pub(crate) fn cached_probes(&self) -> Option<wgpu::Texture> {
        self.cache.borrow().as_ref().map(|c| c.baked.probes.clone())
    }

    /// **Test-only.** The cached bounce volumes in R, G, B order, or `None` when the last bake
    /// skipped them.
    #[cfg(test)]
    pub(crate) fn cached_bounce(&self) -> Option<[wgpu::Texture; 3]> {
        self.cache
            .borrow()
            .as_ref()
            .and_then(|c| c.baked.bounce.clone())
    }

    /// **Test-only.** The cached hit cache, or `None` when the last bake skipped the bounce half.
    #[cfg(test)]
    pub(crate) fn cached_hits(&self) -> Option<wgpu::Buffer> {
        self.cache
            .borrow()
            .as_ref()
            .and_then(|c| c.baked.hits.clone())
    }

    /// **Test-only.** The cached reachability masks, or `None` when nothing is cached.
    #[cfg(test)]
    pub(crate) fn cached_reach(&self) -> Option<wgpu::Buffer> {
        self.cache.borrow().as_ref().map(|c| c.baked.reach.clone())
    }

    /// **Test-only.** Points the next bake at a different light bin — the oracle's seam.
    #[cfg(test)]
    pub(crate) fn set_bin_build(&self, build: BinBuild) {
        self.bin_build.set(build);
    }

    /// **Test-only.** Sets how many filter passes the next bake runs (`0` reads the raw march).
    #[cfg(test)]
    pub(crate) fn set_filter_passes(&self, passes: u32) {
        self.filter_passes.set(Some(passes));
    }

    /// **Test-only.** Sets the probe-rays-per-submit budget the next bake splits by.
    #[cfg(test)]
    pub(crate) fn set_submit_budget(&self, budget: u64) {
        self.submit_budget.set(Some(budget));
    }
}

/// One [`PointLightData`] in `mesh.wgsl`'s premultiplied `Light` convention: `color * intensity` is
/// the diffuse response at `ndl = 1`, the range rides in `position.w`, and `axis` is the point-light
/// encoding.
///
/// Shared with `gi_inject.rs`, which premultiplies the *dynamic* subset the same way: the two halves
/// of one bounce term must agree on what a light is down to the bit, and a second copy of this
/// three-line conversion is exactly how they would stop agreeing.
pub(crate) fn premultiplied(light: &PointLightData) -> Light {
    let c = light.color * light.intensity;
    Light {
        position: [
            light.position.x,
            light.position.y,
            light.position.z,
            light.range,
        ],
        color: [c.x, c.y, c.z, 0.0],
        axis: crate::cluster::POINT_LIGHT_AXIS,
    }
}

/// The bake's `O(lights)` cache-key term: an XXH3 over the sun's presence, direction and colour,
/// then every point's premultiplied `Light` bytes in the pinned extract order, then every spot's
/// packed `Light` bytes — its position, direction, cone, colour and range. Both arrive already
/// filtered to the static set ([`BakeInput`]); a spot's `scatter` and `shadow` are not read by the
/// bake and so not hashed. With no spots the bytes are a point-only set's exactly.
///
/// **The premultiplied form, not the authored one**, is what is hashed, because it is exactly what
/// the bake reads: two lights whose `color`/`intensity` differ but whose product is equal produce
/// the same volume, and the key says so rather than re-baking. Symmetrically, the sun's
/// `light_space` and `bias` are *excluded* — they are camera-fitted and change every frame the
/// camera moves, and the bake never reads either.
pub(crate) fn lights_signature(
    lights: &[PointLightData],
    spots: &[SpotLightData],
    sun: Option<&SunData>,
) -> u64 {
    let mut bytes =
        Vec::with_capacity(1 + 24 + (lights.len() + spots.len()) * std::mem::size_of::<Light>());
    match sun {
        None => bytes.push(0u8),
        Some(sun) => {
            bytes.push(1u8);
            for v in [
                sun.direction.x,
                sun.direction.y,
                sun.direction.z,
                sun.color.x,
                sun.color.y,
                sun.color.z,
            ] {
                bytes.extend_from_slice(&v.to_le_bytes());
            }
        }
    }
    for light in lights {
        bytes.extend_from_slice(bytemuck::bytes_of(&premultiplied(light)));
    }
    for spot in spots {
        bytes.extend_from_slice(bytemuck::bytes_of(&packed_spot(spot)));
    }
    ludion_assets::content_hash(&bytes)
}

/// A probe-lattice-sized 3D volume in [`PROBE_FORMAT`] — storage-writable by the bake, sampled by
/// the mesh pass, copyable for the readback path.
fn probe_volume(device: &wgpu::Device, label: &str, size: wgpu::Extent3d) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size,
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D3,
        format: PROBE_FORMAT,
        usage: wgpu::TextureUsages::STORAGE_BINDING
            | wgpu::TextureUsages::TEXTURE_BINDING
            | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    })
}

/// A whole-texture `D3` view of a probe volume, used for both the storage binding the bake writes
/// through and the sampled binding the mesh pass reads.
fn probe_view(texture: &wgpu::Texture, label: &str) -> wgpu::TextureView {
    texture.create_view(&wgpu::TextureViewDescriptor {
        label: Some(label),
        dimension: Some(wgpu::TextureViewDimension::D3),
        ..Default::default()
    })
}

/// The sampling transform every probe-volume reader applies, `uv = (world - origin) * scale`:
/// `(origin, scale.xyz)`. Probe `i` is the centre of texel `i`, so the texture's `[0, 1]` spans
/// `count` probes, not `count - 1`: `origin` is half a spacing before probe 0 and `scale` is
/// `1 / (count · spacing)`, which makes `uv · count - 0.5 == i` at probe `i` exactly. (Stretching the
/// lattice span onto the texture edges instead lands every sample up to half a probe off toward the
/// volume's edges.) `ProbeLattice.span` still names the lattice's own world extent; only the sampling
/// transform differs from it.
pub(crate) fn probe_sampling(gi: &GiData) -> ([f32; 3], [f32; 3]) {
    let half = 0.5 * gi.probe_spacing;
    let extent = |count: u32| count as f32 * gi.probe_spacing;
    (
        [gi.origin.x - half, gi.origin.y - half, gi.origin.z - half],
        [
            1.0 / extent(gi.count[0]),
            1.0 / extent(gi.count[1]),
            1.0 / extent(gi.count[2]),
        ],
    )
}

/// The largest probe lattice whose bake fits the device the engine requests: the hit cache is the
/// largest per-probe buffer (64 B/probe, against 32 B/probe for the volumes), and it is bound as one
/// storage buffer, so [`engine_limits`]'s `max_storage_buffer_binding_size` divided by the hit
/// cache's bytes per probe is the cap. A lattice past it fails the bake's bind-group validation
/// (`L2010`), so the engine refuses it earlier as `L2105`.
pub fn max_gi_probes() -> u64 {
    engine_limits().max_storage_buffer_binding_size / hit_cache_bytes([1, 1, 1])
}

/// How many bytes the hit cache takes for a `count`-shaped probe lattice: one `u32` per
/// `(probe, k)`, `k < HIT_RAYS`.
///
/// The numbers this bounds, stated where the allocation is: a district lattice of ~460 k probes
/// costs ~30 MB, and [`max_gi_probes`] probes fill one storage binding exactly.
fn hit_cache_bytes(count: [u32; 3]) -> u64 {
    u64::from(count[0])
        * u64::from(count[1])
        * u64::from(count[2])
        * u64::from(HIT_RAYS)
        * std::mem::size_of::<u32>() as u64
}

/// The probe count a lattice of `count` probes falls to when its spacing is multiplied by `scale` —
/// the arithmetic behind [`QualityParams::gi_probe_scale`](crate::QualityParams::gi_probe_scale).
///
/// The lattice covers a world span of `(count - 1) · spacing` per axis, so re-laying it at
/// `spacing · scale` needs `ceil((count - 1) · spacing / (spacing · scale)) + 1` probes — **the
/// spacing cancels**, which is what lets [`PostChain::masked`](crate::PostChain::masked) compute the
/// scaled extent from the count alone, with no scene in reach. `scale` at `1.0` is the exact
/// identity (`ceil(n / 1) == n` for every count a lattice can hold), which is what keeps `full` a
/// byte-for-byte unchanged bake.
///
/// Scaling only ever *removes* probes, so the probe-count budgets `ludion-engine` enforced on the
/// authored lattice cannot be breached from here, and the floor of two probes per axis, which
/// trilinear interpolation needs, survives because the `+ 1` sits outside the `ceil` of a positive.
/// The spacing does grow: `L2105` allows 2048 cells as authored, so up to 8192 scaled, and there the
/// step limit of `probe_reachable` is what bounds the walk.
pub(crate) fn scaled_probe_count(count: [u32; 3], scale: f32) -> [u32; 3] {
    std::array::from_fn(|axis| ((count[axis] - 1) as f32 / scale).ceil() as u32 + 1)
}

/// `gi` re-laid at `scale` times its authored probe spacing: the same volume, coarser.
///
/// Every field the lattice implies moves together — the spacing the bake places probes at, the count
/// it dispatches over, and the span the mesh pass samples through — so a caller cannot scale one and
/// forget another. The authored strengths (`sky_visibility`, `bounce`, `normal_bias`) are the look
/// and are untouched: a machine's setting spends less, it does not re-author.
pub(crate) fn scaled_lattice(gi: &GiData, scale: f32) -> GiData {
    let count = scaled_probe_count(gi.count, scale);
    let probe_spacing = gi.probe_spacing * scale;
    GiData {
        probe_spacing,
        count,
        // `ludion-engine`'s `probe_lattice` arithmetic, verbatim, so a scale of 1.0 reproduces the
        // span it computed rather than merely approximating it.
        span: ludion_core::math::glam::Vec3::new(
            (count[0] - 1) as f32 * probe_spacing,
            (count[1] - 1) as f32 * probe_spacing,
            (count[2] - 1) as f32 * probe_spacing,
        ),
        ..*gi
    }
}

/// The static light subset a bake is entitled to see: every light whose entity carries no
/// `GiDynamic` marker, in the extract order it arrived in, each at its `world` position
/// ([`GiLightPoses`](crate::GiLightPoses); empty keeps the light's own).
///
/// **This filter is the bake-thrash fix**, and it is why it is a named function rather than an
/// inline `filter` at each call site: a marked light is injected per frame, so it must reach neither
/// the volumes (it would be counted twice) nor [`lights_signature`] (its per-frame motion would
/// invalidate the bake on every frame — precisely the cost the marker exists to remove). Callers
/// building a [`BakeInput`] apply it; nothing downstream re-checks the tag.
pub(crate) fn static_lights(lights: &[PointLightData], world: &[Vec3]) -> Vec<PointLightData> {
    lights
        .iter()
        .enumerate()
        .filter(|(_, light)| !light.dynamic)
        .map(|(index, &light)| PointLightData {
            position: world.get(index).copied().unwrap_or(light.position),
            ..light
        })
        .collect()
}

/// The spot half of [`static_lights`]: every spot whose entity carries no `GiDynamic` marker, in
/// extract order. Callers building a [`BakeInput`] apply it, for the same reason.
pub(crate) fn static_spots(spots: &[SpotLightData], poses: &GiLightPoses) -> Vec<SpotLightData> {
    spots
        .iter()
        .enumerate()
        .filter(|(_, spot)| !spot.dynamic)
        .map(|(index, &spot)| SpotLightData {
            position: poses.spots.get(index).copied().unwrap_or(spot.position),
            direction: poses
                .spot_directions
                .get(index)
                .copied()
                .unwrap_or(spot.direction),
            ..spot
        })
        .collect()
}

/// A 1×1×1 volume bound on frames that baked nothing — valid to bind, never sampled (the flag is
/// off) and never written (the shader's bounce stores sit behind the same flag). `STORAGE_BINDING`
/// rides along because the bounce fallbacks fill the compute pass's write slots on a
/// visibility-only bake, which is the one place a bind group needs a texture in both roles.
fn fallback_volume(device: &wgpu::Device, label: &str) -> wgpu::TextureView {
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d {
            width: 1,
            height: 1,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D3,
        format: PROBE_FORMAT,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::STORAGE_BINDING,
        view_formats: &[],
    });
    texture.create_view(&wgpu::TextureViewDescriptor {
        label: Some(label),
        dimension: Some(wgpu::TextureViewDimension::D3),
        ..Default::default()
    })
}

/// The blocking readback path for a baked probe volume: copies `texture` to a staging buffer,
/// [`Gpu::wait`], and decodes its `Rgba16Float` texels to `f32`, flat-indexed `x + w·(y + h·z)`
/// (`WorldVoxelGrid`'s own flat order). Mirrors `ludion-render-graph`'s blocking pixel readback, but a
/// probe volume is a 3D f16 texture rather than a 2D RGBA8 render target, so it cannot reuse that
/// path's row layout.
///
/// `pub(crate)`: the dynamic volume `gi_inject.rs` writes is the same format and layout (§4.1's
/// "unify the storage" taken literally, one texel wider than it needs — the reserved `.a` — rather
/// than a second decode path), so its own debug readback reuses this rather than re-deriving it.
///
/// # Errors
/// `L2005` if the staging buffer cannot be mapped.
pub(crate) fn read_probe_texture(
    gpu: &Gpu,
    texture: &wgpu::Texture,
) -> Result<Vec<[f32; 4]>, Diagnostic> {
    let size = texture.size();
    let (w, h, d) = (size.width, size.height, size.depth_or_array_layers);
    let bytes_per_row = (w * 8).div_ceil(256) * 256;

    let device = gpu.device();
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("gi probe readback"),
        size: (bytes_per_row * h * d) as u64,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
        label: Some("gi probe readback"),
    });
    encoder.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo {
            texture,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        wgpu::TexelCopyBufferInfo {
            buffer: &buffer,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(bytes_per_row),
                rows_per_image: Some(h),
            },
        },
        size,
    );
    gpu.submit(encoder.finish());

    let (tx, rx) = std::sync::mpsc::channel();
    buffer.slice(..).map_async(wgpu::MapMode::Read, move |r| {
        let _ = tx.send(r);
    });
    gpu.wait()?
        .map_err(|error| map_failure(format!("device poll failed: {error}")))?;
    match rx.recv() {
        Ok(Ok(())) => {}
        other => {
            return Err(map_failure(format!(
                "buffer map did not complete: {other:?}"
            )));
        }
    }

    let out = {
        let mapped = buffer
            .slice(..)
            .get_mapped_range()
            .map_err(|error| map_failure(format!("could not access mapped bytes: {error}")))?;
        let mut out = Vec::with_capacity((w * h * d) as usize);
        for z in 0..d {
            for y in 0..h {
                for x in 0..w {
                    let base = ((z * h + y) * bytes_per_row + x * 8) as usize;
                    out.push(std::array::from_fn(|c| {
                        let at = base + c * 2;
                        f16_to_f32(u16::from_le_bytes([mapped[at], mapped[at + 1]]))
                    }));
                }
            }
        }
        out
    };
    buffer.unmap();
    Ok(out)
}

fn map_failure(detail: String) -> Diagnostic {
    Diagnostic::new(
        code::RENDER_READBACK_FAILED,
        format!("could not read the baked GI probe volume back from the GPU: {detail}"),
    )
    .with_help(
        "this usually indicates a lost device or an out-of-memory condition; retry, and check GPU \
         driver stability",
    )
}

/// One IEEE-754 binary16 texel channel as an `f32` — the probe volume's storage format, decoded here
/// so a reader gets world quantities rather than bit patterns. `f32::powi` (not
/// `ludion_core::math::powf`): an integer power is exact repeated squaring, not a platform
/// transcendental, so the determinism rule it exists for does not apply.
pub(crate) fn f16_to_f32(bits: u16) -> f32 {
    let sign = if bits & 0x8000 != 0 { -1.0 } else { 1.0 };
    let exponent = ((bits >> 10) & 0x1f) as i32;
    let mantissa = (bits & 0x3ff) as f32;
    match exponent {
        0 => sign * mantissa * 2.0f32.powi(-24),
        31 => {
            sign * if mantissa == 0.0 {
                f32::INFINITY
            } else {
                f32::NAN
            }
        }
        _ => sign * (1.0 + mantissa / 1024.0) * 2.0f32.powi(exponent - 15),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gi_bin::{BIN_CELLS, bin_cell_of, build_bin};
    use crate::quality::QualityParams;
    use crate::voxel_bake::VoxelBake;
    use ludion_core::math::glam::{Mat4, Vec3};
    use std::cell::Cell;

    /// The ray count every fixture below bakes at, named rather than defaulted.
    ///
    /// **It is what makes the exact-value assertions in this module legitimate.** The ray set is
    /// re-derived at every count rather than truncated, so a probe's `33/64`, its `1.0` and its
    /// `[0.0; 4]` are statements about *this* count and no other — every one of them is a full-quality
    /// test, and saying so at the fixture is what keeps that from being an accident of whichever
    /// value happened to be the default.
    const FULL_RAYS: u32 = QualityParams::FULL.gi_rays;

    fn skip_or_gpu(name: &str) -> Option<Gpu> {
        match Gpu::request() {
            Ok(gpu) => Some(gpu),
            Err(d) if ludion_core::require_gpu::is_no_adapter(std::slice::from_ref(&d)) => {
                eprintln!("SKIPPED {name}: no GPU adapter");
                None
            }
            Err(d) => panic!("gpu request failed: {d:?}"),
        }
    }

    /// The fixture world: a `16 × 12 × 16` unit-cell grid whose bottom `floor` cell rows are solid
    /// across the whole footprint and whose remainder is open to the sky. Six rows is deliberately
    /// deeper than the push-out's reach, so a probe in the middle of the slab has no free cell to be
    /// pushed to and must report darkness.
    fn slab_grid(floor: u32) -> WorldVoxelGrid {
        let extent = [16u32, 12, 16];
        let total = (extent[0] * extent[1] * extent[2]) as usize;
        let mut occupancy = vec![false; total];
        for z in 0..extent[2] {
            for y in 0..floor {
                for x in 0..extent[0] {
                    let flat = x + extent[0] * (y + extent[1] * z);
                    occupancy[flat as usize] = true;
                }
            }
        }
        WorldVoxelGrid {
            origin: Vec3::ZERO,
            cell_size: 1.0,
            extent,
            occupancy,
            albedo: vec![[1.0, 1.0, 1.0, 1.0]; total],
            emissive: vec![0.0; total],
            hash: 0,
        }
        .sealed()
    }

    /// A closed emissive box: an `8³` unit-cell grid whose outer one-cell skin is solid with albedo
    /// `1.0` and emissive `radiance`, and whose interior is free. Every ray from an interior probe
    /// meets that skin and none escapes, which is what lets a test state the expected reconstruction
    /// as *the emitter's own radiance* rather than as a recorded number.
    fn shell_grid(radiance: f32) -> WorldVoxelGrid {
        let extent = [8u32, 8, 8];
        let total = (extent[0] * extent[1] * extent[2]) as usize;
        let mut occupancy = vec![false; total];
        for z in 0..extent[2] {
            for y in 0..extent[1] {
                for x in 0..extent[0] {
                    let skin = x == 0
                        || y == 0
                        || z == 0
                        || x == extent[0] - 1
                        || y == extent[1] - 1
                        || z == extent[2] - 1;
                    let flat = x + extent[0] * (y + extent[1] * z);
                    occupancy[flat as usize] = skin;
                }
            }
        }
        WorldVoxelGrid {
            origin: Vec3::ZERO,
            cell_size: 1.0,
            extent,
            occupancy,
            albedo: vec![[1.0, 1.0, 1.0, 1.0]; total],
            emissive: vec![radiance; total],
            hash: 0,
        }
        .sealed()
    }

    /// The lattice `ludion-engine` would size over `grid` at `probe_spacing`, computed here so the
    /// renderer's tests need no engine dependency (the arithmetic itself is pinned by the
    /// voxelizer's own tests).
    fn gi_data(grid: &WorldVoxelGrid, probe_spacing: f32) -> GiData {
        let count = std::array::from_fn(|axis| {
            let span = grid.extent[axis] as f32 * grid.cell_size;
            (span / probe_spacing).ceil().max(1.0) as u32 + 1
        });
        GiData {
            probe_spacing,
            normal_bias: 0.25,
            sky_visibility: 1.0,
            bounce: 0.0,
            count,
            origin: grid.origin,
            span: Vec3::new(
                (count[0] - 1) as f32 * probe_spacing,
                (count[1] - 1) as f32 * probe_spacing,
                (count[2] - 1) as f32 * probe_spacing,
            ),
        }
    }

    /// **Test-only.** Copies a baked probe volume back to the CPU as one `[f32; 4]` per probe, flat
    /// indexed `x + count.x·(y + count.y·z)` — the same flat order [`WorldVoxelGrid`] uses.
    ///
    /// Blocking, and unpads the 256-byte row alignment `copy_texture_to_buffer` requires (unlike the
    /// `write_texture` upload path, which needs none). It lives under `cfg(test)`: reading a probe
    /// volume back is how the bake is *asserted*, never how it is used.
    fn read_probes(gpu: &Gpu, texture: &wgpu::Texture) -> Vec<[f32; 4]> {
        let size = texture.size();
        let (w, h, d) = (size.width, size.height, size.depth_or_array_layers);
        let bytes_per_row = (w * 8).div_ceil(256) * 256;

        let device = gpu.device();
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("gi probe readback"),
            size: (bytes_per_row * h * d) as u64,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("gi probe readback"),
        });
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(bytes_per_row),
                    rows_per_image: Some(h),
                },
            },
            size,
        );
        gpu.queue().submit(Some(encoder.finish()));

        let (tx, rx) = std::sync::mpsc::channel();
        buffer.slice(..).map_async(wgpu::MapMode::Read, move |r| {
            let _ = tx.send(r);
        });
        device
            .poll(wgpu::PollType::wait_indefinitely())
            .expect("device poll succeeds");
        rx.recv().expect("map completes").expect("map succeeds");

        let mapped = buffer.slice(..).get_mapped_range().expect("mapped range");
        let mut out = Vec::with_capacity((w * h * d) as usize);
        for z in 0..d {
            for y in 0..h {
                for x in 0..w {
                    let base = ((z * h + y) * bytes_per_row + x * 8) as usize;
                    out.push(std::array::from_fn(|c| {
                        let at = base + c * 2;
                        f16_to_f32(u16::from_le_bytes([mapped[at], mapped[at + 1]]))
                    }));
                }
            }
        }
        drop(mapped);
        buffer.unmap();
        out
    }

    /// A point light in the shape `extract` hands the renderer. `dynamic: false` throughout — this
    /// module bakes, and the bake's whole subject is the static (unmarked) light set.
    fn point_light(position: Vec3, color: Vec3, intensity: f32, range: f32) -> PointLightData {
        PointLightData {
            position,
            color,
            intensity,
            range,
            dynamic: false,
            shadow: None,
            scatter: 0.0,
        }
    }

    /// A spot light in the shape `extract` hands the renderer, its cone given as half-angles in
    /// degrees.
    fn spot_light(
        position: Vec3,
        direction: Vec3,
        color: Vec3,
        range: f32,
        inner_deg: f32,
        outer_deg: f32,
    ) -> SpotLightData {
        SpotLightData {
            position,
            direction,
            color,
            intensity: 1.0,
            range,
            cos_inner: inner_deg.to_radians().cos(),
            cos_outer: outer_deg.to_radians().cos(),
            dynamic: false,
            shadow: None,
            scatter: 0.0,
        }
    }

    /// Bakes `grid` at `probe_spacing` and [`FULL_RAYS`], reading the visibility volume back — the
    /// whole path a caller of [`GiBake::resolve`] drives, minus the frame around it. Lightless and
    /// sunless, so the visibility assertions measure only the march.
    fn bake_and_read(
        gpu: &Gpu,
        grid: &WorldVoxelGrid,
        probe_spacing: f32,
    ) -> (GiData, Vec<[f32; 4]>) {
        bake_and_read_passes(gpu, grid, probe_spacing, None)
    }

    /// [`bake_and_read`] with the filter pass count pinned: `Some(0)` reads the raw march, which the
    /// arithmetic tests state their exact values about.
    fn bake_and_read_passes(
        gpu: &Gpu,
        grid: &WorldVoxelGrid,
        probe_spacing: f32,
        passes: Option<u32>,
    ) -> (GiData, Vec<[f32; 4]>) {
        let voxel_bake = VoxelBake::new();
        let voxel = voxel_bake
            .resolve(gpu, Some(grid))
            .expect("a Some grid uploads its textures");
        let gi = gi_data(grid, probe_spacing);
        let bake = GiBake::new(gpu);
        if let Some(passes) = passes {
            bake.set_filter_passes(passes);
        }
        let resolved = bake.resolve(
            gpu,
            Some(BakeInput {
                grid,
                origin: Vec3::ZERO,
                gi: &gi,
                albedo: &voxel.albedo,
                occupancy: &voxel.emissive_occupancy,
                lights: &[],
                spots: &[],
                sun: None,
                rays: FULL_RAYS,
            }),
        );
        assert_eq!(resolved.origin[3], 1.0, "a baked frame carries the flag on");
        let probes = bake.cached_probes().expect("the bake caches its volume");
        (gi, read_probes(gpu, &probes))
    }

    /// **The physics gate.** On a world whose bottom six cell rows are solid and whose upper half is
    /// open sky, a probe above the slab sees most of the sphere and leans *upward*, while a probe
    /// buried in the middle of the slab — deeper than the push-out can reach — reads exactly zero.
    /// Without this the bake is unverified: every other test here would pass on a shader that wrote
    /// a constant.
    #[test]
    fn needs_gpu_a_probe_above_a_slab_sees_sky_and_one_buried_inside_it_reads_zero() {
        let Some(gpu) =
            skip_or_gpu("a_probe_above_a_slab_sees_sky_and_one_buried_inside_it_reads_zero")
        else {
            return;
        };
        let grid = slab_grid(6);
        let (gi, probes) = bake_and_read(&gpu, &grid, 2.0);
        let at = |i: usize, j: usize, k: usize| {
            probes[i + gi.count[0] as usize * (j + gi.count[1] as usize * k)]
        };

        // World (8, 10, 8): four cells clear of the slab's top, in the middle of the footprint.
        let above = at(4, 5, 4);
        assert!(
            above[0] > 0.6 && above[0] < 0.95,
            "a probe above the slab must see most of the sphere but not all of it — the slab \
             blocks the steeper half of its downward rays; DC was {}",
            above[0]
        );
        // `.yzw` is the L1 vector, so index 2 is its world +Y component.
        assert!(
            above[2] > 4.0 * above[1].abs().max(above[3].abs()),
            "the L1 vector must lean toward the open sky (+Y) and dominate its horizontal wobble; \
             it was {above:?}"
        );

        // World (8, 2, 8): the middle of a six-row slab, with every cell within the push-out's 5³
        // reach also solid.
        let buried = at(4, 1, 4);
        assert_eq!(
            buried, [0.0; 4],
            "a probe with no free cell in reach must contribute darkness, not sky"
        );
    }

    /// **The rim gate.** The lattice routinely puts probes exactly on the grid's far faces —
    /// `count = ceil(span / spacing) + 1` lands the last one on the face itself whenever the spacing
    /// divides the span, which `slab_grid`'s 16-unit X at spacing 2.0 does (probe `i = 8` sits at
    /// `x = 16`, the grid's own max face). Every ray from there with a positive X component leaves
    /// the box at the instant it starts, so it sees sky no matter what is behind it.
    ///
    /// The expected value is the ray set's own arithmetic, not a tuned tolerance: visibility is
    /// binary per ray, the rays pointing out of the face escape and the rays pointing into the slab
    /// are blocked by its first cell, so the DC term is exactly the fraction of the [`FULL_RAYS`]
    /// spherical Fibonacci directions with `x > 0`. That fraction is 33/64 = 0.515625, and both the
    /// accumulated sum and the quotient are exact in binary — no rounding to absorb.
    ///
    /// **A full-quality statement, not a universal one**: a cheaper `gi_rays` re-derives the whole
    /// set, so its outward fraction is a different (equally exact) number. The fixture bakes at
    /// [`FULL_RAYS`] and the expected value is computed from it.
    ///
    /// This probe reads 0.0 under a DDA that treats "leaves the box at t = 0" as "did not leave":
    /// the ray gets clamped back into the boundary cell and reads *its* occupancy, which is the slab.
    /// The symptom is a dark rim around every GI volume.
    #[test]
    fn needs_gpu_a_probe_on_the_grids_max_face_sees_the_sky_behind_it() {
        let Some(gpu) = skip_or_gpu("a_probe_on_the_grids_max_face_sees_the_sky_behind_it") else {
            return;
        };
        let grid = slab_grid(6);
        // The raw march: the filter would average the rim with its neighbours.
        let (gi, probes) = bake_and_read_passes(&gpu, &grid, 2.0, Some(0));
        assert_eq!(
            gi.count,
            [9, 7, 9],
            "the lattice reaches the far face exactly"
        );

        // A probe (8, 1, z) = world (16, 2, 2z): on the max-X face, at a height the slab fills, so
        // the one cell the boundary clamp would read is solid and the two answers are 0.0 and ~0.5.
        // Every probe traces its own azimuth-rotated set, so the expected fraction is that probe's
        // outward count. Probes on the z faces (z = 0 and 8) also see out through those, so only the
        // interior z are candidates; one with a ray grazing the face plane (`|x| < 1e-3`) would make
        // "which side" a precision question, so the first candidate free of one is used.
        let (z, rays) = (1..8)
            .map(|z| (z, probe_ray_set(8 + 9 * (1 + 7 * z))))
            .find(|(_, rays)| rays.iter().all(|d| d[0].abs() > 1e-3))
            .expect("some rim probe has no ray along the face");
        let rim = probes[(8 + 9 * (1 + 7 * z)) as usize];
        let outward = rays.iter().filter(|d| d[0] > 0.0).count();
        assert_eq!(
            rim[0],
            outward as f32 / FULL_RAYS as f32,
            "a probe on the max face must see every ray that points off it ({outward} of \
             {FULL_RAYS}); it read {}",
            rim[0],
        );
        assert!(
            rim[1] > 0.5 && rim[1] > 4.0 * rim[2].abs().max(rim[3].abs()),
            "and lean out through that face (+X), dominating the other two bands: {rim:?}"
        );
    }

    /// `gi_rays.wgsl`'s `ray_direction` mirrored on the CPU: 64 spherical Fibonacci directions,
    /// evenly spaced in `cos(elevation)` and advanced by the golden angle in azimuth. It exists so a
    /// test can state an expected visibility as *the fraction of the sphere a probe can reach*
    /// rather than as a recorded number. Every ray's `|cos(phi)|` is above 0.004, hundreds of times
    /// the `f32` error in the azimuth, so which side of the face a ray falls on is not a precision
    /// question.
    fn ray_set() -> Vec<[f32; 3]> {
        ray_set_of(FULL_RAYS as usize)
    }

    /// `gi_rays.wgsl`'s `probe_azimuth` mirrored on the CPU: the PCG hash of the probe's flat index,
    /// mapped to `[0, TAU)`.
    fn probe_azimuth(probe_flat: u32) -> f32 {
        let state = probe_flat
            .wrapping_mul(747_796_405)
            .wrapping_add(2_891_336_453);
        let word = ((state >> ((state >> 28) + 4)) ^ state).wrapping_mul(277_803_737);
        let hash = (word >> 22) ^ word;
        std::f32::consts::TAU * (hash >> 8) as f32 / 16_777_216.0
    }

    /// The ray set one probe traces: [`ray_set`] rotated about +Y by that probe's azimuth, as
    /// `probe_ray_direction` does.
    fn probe_ray_set(probe_flat: u32) -> Vec<[f32; 3]> {
        let (s, c) = probe_azimuth(probe_flat).sin_cos();
        ray_set()
            .iter()
            .map(|d| [c * d[0] + s * d[2], d[1], c * d[2] - s * d[0]])
            .collect()
    }

    /// The same construction at an arbitrary ray count — what a quality setting moving `RAYS` would
    /// make the shader trace.
    fn ray_set_of(rays: usize) -> Vec<[f32; 3]> {
        const GOLDEN_RATIO_INVERSE: f32 = 0.618_034;
        (0..rays)
            .map(|i| {
                let y = 1.0 - 2.0 * (i as f32 + 0.5) / rays as f32;
                let r = (1.0f32 - y * y).max(0.0).sqrt();
                let phi = std::f32::consts::TAU * (i as f32 * GOLDEN_RATIO_INVERSE).fract();
                [r * phi.cos(), y, r * phi.sin()]
            })
            .collect()
    }

    /// **The `gi_rays` quality axis's precondition** (`Plan/scalability.md`): moving `RAYS`
    /// must leave the estimator well formed at the new count.
    ///
    /// It does, but *not* by truncation, and the difference is the whole point. Only the azimuth
    /// `TAU * fract(i * phi_inv)` is count-free; the elevation `1 - 2(i + 0.5)/RAYS` divides by the
    /// count, so a smaller `RAYS` **re-derives every direction** rather than keeping a prefix of the
    /// 64-ray set — ray `i` of a 32-ray set is nowhere near ray `i` of the 64-ray one. That is the
    /// desirable behaviour: each count is a complete sphere on its own terms, which is what these
    /// assertions state. Two consequences ride on it and are load-bearing elsewhere — the bake's
    /// result changes wholesale with the count (so no two counts' probes are comparable, and the
    /// count belongs in the bake's cache key), and `gi_inject.wgsl` must divide by the *same* count
    /// the bake traced or replay a direction the march never took.
    ///
    /// The contrast case at the end is why [`HIT_RAYS`] is strided rather than prefixed: a
    /// contiguous prefix of a **fixed** set really is a polar cap, and that failure is a different
    /// thing from the re-derivation above.
    #[test]
    fn the_fibonacci_ray_set_is_a_whole_sphere_at_every_quality_ray_count() {
        for rays in [16usize, 32, 48, 64] {
            let set = ray_set_of(rays);

            // Balanced: a one-sided set's mean direction has length O(1), not O(1/1000).
            let sum = set.iter().fold([0.0f64; 3], |a, d| {
                [
                    a[0] + f64::from(d[0]),
                    a[1] + f64::from(d[1]),
                    a[2] + f64::from(d[2]),
                ]
            });
            let mean = (sum[0] * sum[0] + sum[1] * sum[1] + sum[2] * sum[2]).sqrt() / rays as f64;
            assert!(
                mean < 0.01,
                "{rays} rays lean toward one direction; the mean direction's length was {mean}",
            );

            // Even on every axis: each open hemisphere holds about half the set.
            for (axis, name) in [(0, "x"), (1, "y"), (2, "z")] {
                let positive = set.iter().filter(|d| d[axis] > 0.0).count() as i64;
                let skew = (positive - rays as i64 / 2).abs();
                assert!(
                    skew <= 2,
                    "{rays} rays put {positive} in the +{name} hemisphere, not about {}",
                    rays / 2,
                );
            }

            // Distribution *quality* is what must be count-invariant: the closest pair sits at a
            // near-constant multiple of the packing bound `acos(1 - 2/N)` at every count, so a
            // cheaper preset is a coarser sphere and never a clumped one.
            let mut min_sep = std::f64::consts::PI;
            for (i, a) in set.iter().enumerate() {
                for b in &set[i + 1..] {
                    let dot = f64::from(a[0]) * f64::from(b[0])
                        + f64::from(a[1]) * f64::from(b[1])
                        + f64::from(a[2]) * f64::from(b[2]);
                    min_sep = min_sep.min(dot.clamp(-1.0, 1.0).acos());
                }
            }
            let bound = (1.0 - 2.0 / rays as f64).acos();
            let ratio = min_sep / bound;
            assert!(
                (1.4..1.7).contains(&ratio),
                "{rays} rays pack at {ratio}x the bound; every count measures ~1.55x",
            );
        }

        // The strided-vs-prefix contrast, stated as the numbers rather than left to the comment.
        let prefix_low = ray_set()[..HIT_RAYS as usize]
            .iter()
            .fold(f32::MAX, |m, d| m.min(d[1]));
        assert!(
            prefix_low > 0.5,
            "a contiguous prefix of the 64-ray set is a cap about +Y; its lowest ray was {prefix_low}",
        );
        let native_low = ray_set_of(HIT_RAYS as usize)
            .iter()
            .fold(f32::MAX, |m, d| m.min(d[1]));
        assert!(
            native_low < -0.9,
            "a natively-16-ray set reaches both poles; its lowest ray was {native_low}",
        );
    }

    /// The hit cache holds every `RAYS / HIT_RAYS`'th ray, so a `gi_rays` a quality setting can
    /// select must be a whole multiple of [`HIT_RAYS`] — otherwise the stride is fractional and the
    /// cached slots stop spanning the sphere evenly. This is the constraint on the axis's *values*,
    /// separate from the direction maths above.
    #[test]
    fn every_selectable_ray_count_is_a_whole_number_of_cache_strides() {
        for rays in [16u32, 32, 48, 64] {
            assert_eq!(
                rays % HIT_RAYS,
                0,
                "{rays} rays would stride the {HIT_RAYS}-slot hit cache fractionally",
            );
        }
    }

    /// A grid with no occupancy at all: every ray escapes, so every probe's DC term is exactly 1 and
    /// its L1 vector is the ray set's own residual — near zero, because the spherical Fibonacci
    /// directions sum to nothing. This is the escape path's own gate, and the balance assertion is
    /// what would catch a ray set that had quietly become one-sided.
    #[test]
    fn needs_gpu_an_empty_grid_bakes_full_visibility_and_a_balanced_ray_set() {
        let Some(gpu) = skip_or_gpu("an_empty_grid_bakes_full_visibility_and_a_balanced_ray_set")
        else {
            return;
        };
        let grid = slab_grid(0);
        let (_, probes) = bake_and_read(&gpu, &grid, 4.0);

        for probe in &probes {
            assert_eq!(
                probe[0], 1.0,
                "every ray escapes an empty grid, so the DC term is exactly 1"
            );
            let lean = (probe[1] * probe[1] + probe[2] * probe[2] + probe[3] * probe[3]).sqrt();
            assert!(
                lean < 0.05,
                "an unoccluded probe has no preferred direction; the L1 vector's length was {lean}"
            );
        }
    }

    /// Resolving the same grid and spacing twice bakes once: the second call is a cache hit, not a
    /// second dispatch. A changed `probe_spacing` is a different lattice and must re-bake.
    #[test]
    fn needs_gpu_an_unchanged_grid_and_spacing_bakes_once() {
        let Some(gpu) = skip_or_gpu("an_unchanged_grid_and_spacing_bakes_once") else {
            return;
        };
        let grid = slab_grid(6);
        let voxel_bake = VoxelBake::new();
        let voxel = voxel_bake.resolve(&gpu, Some(&grid)).expect("an upload");
        let bake = GiBake::new(&gpu);
        let input = |gi: &GiData| {
            bake.resolve(
                &gpu,
                Some(BakeInput {
                    grid: &grid,
                    origin: Vec3::ZERO,
                    gi,
                    albedo: &voxel.albedo,
                    occupancy: &voxel.emissive_occupancy,
                    lights: &[],
                    spots: &[],
                    sun: None,
                    rays: FULL_RAYS,
                }),
            )
        };

        let coarse = gi_data(&grid, 4.0);
        input(&coarse);
        assert_eq!(bake.bake_count(), 1, "the first resolve bakes");
        input(&coarse);
        assert_eq!(
            bake.bake_count(),
            1,
            "an unchanged grid and spacing is a cache hit, not a second dispatch"
        );

        let fine = gi_data(&grid, 2.0);
        input(&fine);
        assert_eq!(
            bake.bake_count(),
            2,
            "a changed probe_spacing is a different lattice and must re-bake"
        );
    }

    /// **The ray count is a cache key, because a different count is a different volume.** The
    /// elevation term divides by it, so lowering `gi_rays` re-derives every direction rather than
    /// keeping a prefix — a bake held over from another count would be a *stale* volume, not a
    /// coarser one, and nothing downstream could tell.
    ///
    /// The resolved frame carries the count out with it too ([`ResolvedGi::rays`]), which is what
    /// the injection divides by rather than re-reading the machine's setting.
    #[test]
    fn needs_gpu_a_changed_ray_count_re_bakes_and_travels_with_the_resolved_frame() {
        let Some(gpu) =
            skip_or_gpu("a_changed_ray_count_re_bakes_and_travels_with_the_resolved_frame")
        else {
            return;
        };
        let grid = slab_grid(6);
        let voxel_bake = VoxelBake::new();
        let voxel = voxel_bake.resolve(&gpu, Some(&grid)).expect("an upload");
        let bake = GiBake::new(&gpu);
        let mut gi = gi_data(&grid, 4.0);
        gi.bounce = 1.0;
        let run = |rays: u32| {
            bake.resolve(
                &gpu,
                Some(BakeInput {
                    grid: &grid,
                    origin: Vec3::ZERO,
                    gi: &gi,
                    albedo: &voxel.albedo,
                    occupancy: &voxel.emissive_occupancy,
                    lights: &[],
                    spots: &[],
                    sun: None,
                    rays,
                }),
            )
        };

        let full = run(FULL_RAYS);
        assert_eq!(bake.bake_count(), 1, "the first resolve bakes");
        assert_eq!(
            full.rays, FULL_RAYS,
            "the resolved frame names its own count"
        );
        run(FULL_RAYS);
        assert_eq!(
            bake.bake_count(),
            1,
            "an unchanged count is a cache hit, not a second dispatch",
        );

        let lowered = run(QualityParams::LOW.gi_rays);
        assert_eq!(
            bake.bake_count(),
            2,
            "a changed `gi_rays` re-derives every direction and must re-bake — serving the cached \
             volume would hand a lowered machine the full-quality bake",
        );
        assert_eq!(lowered.rays, QualityParams::LOW.gi_rays);
        run(FULL_RAYS);
        assert_eq!(
            bake.bake_count(),
            3,
            "and back again: the single-entry cache holds one count at a time",
        );
    }

    /// A frame with no `GiVolume` binds the fallback volume and carries a zero flag, and drops any
    /// volume baked for a previous scene rather than leaving it resident for a stale cache hit.
    #[test]
    fn needs_gpu_resolving_none_returns_the_fallback_and_clears_the_cache() {
        let Some(gpu) = skip_or_gpu("resolving_none_returns_the_fallback_and_clears_the_cache")
        else {
            return;
        };
        let grid = slab_grid(6);
        let voxel_bake = VoxelBake::new();
        let voxel = voxel_bake.resolve(&gpu, Some(&grid)).expect("an upload");
        let bake = GiBake::new(&gpu);
        let gi = gi_data(&grid, 4.0);

        bake.resolve(
            &gpu,
            Some(BakeInput {
                grid: &grid,
                origin: Vec3::ZERO,
                gi: &gi,
                albedo: &voxel.albedo,
                occupancy: &voxel.emissive_occupancy,
                lights: &[],
                spots: &[],
                sun: None,
                rays: FULL_RAYS,
            }),
        );
        assert!(bake.cached_probes().is_some(), "a GI frame caches a volume");

        let resolved = bake.resolve(&gpu, None);
        assert_eq!(
            resolved.origin[3], 0.0,
            "an absent GiVolume carries the flag off"
        );
        assert!(
            bake.cached_probes().is_none(),
            "None drops the cached volume"
        );
    }

    /// **The unit gate.** A probe fully enclosed by an emissive shell of radiance `L` with albedo
    /// `1.0` must reconstruct `gi_bounce ≈ L` in every direction.
    ///
    /// This is what pins the storage layout's units claim to arithmetic instead of prose. The bake
    /// writes `sh0 = (1/N)ΣL` and `sh1 = 3·(1/N)ΣL·ω`, and the consumer reconstructs
    /// `M(n) = sh0 + (2/3)·dot(sh1, n)` — the cosine-weighted mean incoming radiance, the *same*
    /// quantity `ibl.wgsl` stores in the irradiance cube (no 1/PI). With every ray hitting a surface
    /// of the same radiance, `M(n)` collapses to `L` for every `n`, so a bake that dropped the `3.0`
    /// normalization, folded in a stray `1/PI`, or averaged over the wrong ray count reads wrong
    /// here rather than merely looking dim at the sitting.
    #[test]
    fn needs_gpu_an_enclosing_emissive_shell_reconstructs_its_own_radiance() {
        let Some(gpu) = skip_or_gpu("an_enclosing_emissive_shell_reconstructs_its_own_radiance")
        else {
            return;
        };
        const RADIANCE: f32 = 2.0;
        let grid = shell_grid(RADIANCE);
        let voxel_bake = VoxelBake::new();
        let voxel = voxel_bake.resolve(&gpu, Some(&grid)).expect("an upload");
        let mut gi = gi_data(&grid, 4.0);
        gi.bounce = 1.0;
        assert_eq!(gi.count, [3, 3, 3], "probes at 0, 4 and 8 on every axis");

        let bake = GiBake::new(&gpu);
        let input = BakeInput {
            grid: &grid,
            origin: Vec3::ZERO,
            gi: &gi,
            albedo: &voxel.albedo,
            occupancy: &voxel.emissive_occupancy,
            lights: &[],
            spots: &[],
            sun: None,
            rays: FULL_RAYS,
        };
        bake.resolve(&gpu, Some(input));

        let volumes = bake
            .cached_bounce()
            .expect("a non-zero bounce bakes the three volumes");
        let channels: Vec<Vec<[f32; 4]>> = volumes.iter().map(|t| read_probes(&gpu, t)).collect();
        // Probe (1, 1, 1) = world (4, 4, 4), the shell's interior centre.
        let center = 1 + 3 * (1 + 3);
        let normals = [
            Vec3::X,
            Vec3::NEG_X,
            Vec3::Y,
            Vec3::NEG_Y,
            Vec3::Z,
            Vec3::NEG_Z,
            Vec3::ONE.normalize(),
        ];
        let mut worst = 0.0f32;
        for (c, channel) in channels.iter().enumerate() {
            let sh = channel[center];
            for n in normals {
                // `mesh.wgsl`'s reconstruction, restated: sh0 + (2/3)·dot(sh1, n).
                let m = sh[0] + (2.0 / 3.0) * (sh[1] * n.x + sh[2] * n.y + sh[3] * n.z);
                let error = (m - RADIANCE).abs() / RADIANCE;
                worst = worst.max(error);
                assert!(
                    error < 0.02,
                    "channel {c} reconstructed {m} along {n:?} where the enclosing shell radiates \
                     {RADIANCE}; the SH-L1 coefficients were {sh:?}"
                );
            }
        }
        eprintln!("bounce reconstruction: worst relative error {worst:.5}");

        // The readback shape carries the same DC term, so the instrument and the volume agree.
        let read = bake
            .resolve_and_read(
                &gpu,
                &BakeInput {
                    grid: &grid,
                    origin: Vec3::ZERO,
                    gi: &gi,
                    albedo: &voxel.albedo,
                    occupancy: &voxel.emissive_occupancy,
                    lights: &[],
                    spots: &[],
                    sun: None,
                    rays: FULL_RAYS,
                },
            )
            .expect("the readback maps");
        let dc = read
            .bounce
            .expect("a bounce bake reads back a bounce volume")[center];
        for (c, v) in dc.iter().enumerate() {
            assert_eq!(
                *v, channels[c][center][0],
                "the readback's DC term is the volume's own"
            );
        }
    }

    /// **The cache gate.** The bake's key covers everything the bounce integrates and nothing it
    /// applies at sample time: an unchanged light set is a hit, a moved or recoloured or
    /// re-intensified light re-bakes, and flipping `bounce` between two *non-zero* values does not
    /// (strength multiplies the sampled result, it does not change what is written). Only the
    /// zero/non-zero discriminant participates, because that is what decides whether the volumes
    /// exist at all.
    #[test]
    fn needs_gpu_the_bake_key_tracks_the_lights_and_the_bounce_switch() {
        let Some(gpu) = skip_or_gpu("the_bake_key_tracks_the_lights_and_the_bounce_switch") else {
            return;
        };
        let grid = slab_grid(6);
        let voxel_bake = VoxelBake::new();
        let voxel = voxel_bake.resolve(&gpu, Some(&grid)).expect("an upload");
        let bake = GiBake::new(&gpu);
        let mut gi = gi_data(&grid, 4.0);
        gi.bounce = 1.0;

        let run = |gi: &GiData, lights: &[PointLightData], sun: Option<&SunData>| {
            bake.resolve(
                &gpu,
                Some(BakeInput {
                    grid: &grid,
                    origin: Vec3::ZERO,
                    gi,
                    albedo: &voxel.albedo,
                    occupancy: &voxel.emissive_occupancy,
                    lights,
                    spots: &[],
                    sun,
                    rays: FULL_RAYS,
                }),
            );
        };

        let lights = [point_light(Vec3::new(8.0, 8.0, 8.0), Vec3::ONE, 2.0, 10.0)];
        run(&gi, &lights, None);
        assert_eq!(bake.bake_count(), 1, "the first resolve bakes");
        run(&gi, &lights, None);
        assert_eq!(
            bake.bake_count(),
            1,
            "an unchanged light set is a cache hit, not a second dispatch"
        );

        let mut moved = lights;
        moved[0].position.x += 1.0;
        run(&gi, &moved, None);
        assert_eq!(bake.bake_count(), 2, "a moved light re-bakes");

        let mut recolored = moved;
        recolored[0].color = Vec3::new(1.0, 0.5, 0.25);
        run(&gi, &recolored, None);
        assert_eq!(bake.bake_count(), 3, "a changed light colour re-bakes");

        let mut brighter = recolored;
        brighter[0].intensity = 4.0;
        run(&gi, &brighter, None);
        assert_eq!(bake.bake_count(), 4, "a changed light intensity re-bakes");

        let mut stronger = gi;
        stronger.bounce = 1.75;
        run(&stronger, &brighter, None);
        assert_eq!(
            bake.bake_count(),
            4,
            "bounce strength is applied at sample time, so two non-zero values share one bake"
        );

        let mut off = gi;
        off.bounce = 0.0;
        run(&off, &brighter, None);
        assert_eq!(
            bake.bake_count(),
            5,
            "turning bounce off changes what is written and must re-bake"
        );
        assert!(
            bake.cached_bounce().is_none(),
            "a zero-bounce bake allocates no bounce volumes"
        );
    }

    /// The sun enters the key by the two fields the bake reads and by nothing else. Its
    /// `light_space` and `bias` are camera-fitted and move every frame the camera does; hashing them
    /// would re-voxelize the world on every step the player takes.
    #[test]
    fn needs_gpu_the_bake_key_reads_the_suns_direction_and_colour_but_not_its_shadow_fit() {
        let Some(gpu) =
            skip_or_gpu("the_bake_key_reads_the_suns_direction_and_colour_but_not_its_shadow_fit")
        else {
            return;
        };
        let grid = slab_grid(6);
        let voxel_bake = VoxelBake::new();
        let voxel = voxel_bake.resolve(&gpu, Some(&grid)).expect("an upload");
        let bake = GiBake::new(&gpu);
        let mut gi = gi_data(&grid, 4.0);
        gi.bounce = 1.0;

        let run = |sun: Option<&SunData>| {
            bake.resolve(
                &gpu,
                Some(BakeInput {
                    grid: &grid,
                    origin: Vec3::ZERO,
                    gi: &gi,
                    albedo: &voxel.albedo,
                    occupancy: &voxel.emissive_occupancy,
                    lights: &[],
                    spots: &[],
                    sun,
                    rays: FULL_RAYS,
                }),
            );
        };
        let sun = |direction: Vec3, color: Vec3, fit: f32| SunData {
            direction,
            color,
            light_space: Mat4::from_scale(Vec3::splat(fit)),
            bias: fit,
            angular_radius: 0.0,
            cascades: None,
        };
        let down = Vec3::new(0.0, -1.0, 0.0);

        run(Some(&sun(down, Vec3::ONE, 1.0)));
        assert_eq!(bake.bake_count(), 1, "the first sun bakes");
        run(Some(&sun(down, Vec3::ONE, 7.0)));
        assert_eq!(
            bake.bake_count(),
            1,
            "a re-fitted shadow map is not an input to the bake and must not invalidate it"
        );
        run(Some(&sun(
            Vec3::new(0.3, -1.0, 0.1).normalize(),
            Vec3::ONE,
            1.0,
        )));
        assert_eq!(bake.bake_count(), 2, "a moved sun re-bakes");
        run(Some(&sun(down, Vec3::new(1.0, 0.8, 0.6), 1.0)));
        assert_eq!(bake.bake_count(), 3, "a recoloured sun re-bakes");
        run(None);
        assert_eq!(bake.bake_count(), 4, "losing the sun re-bakes");
    }

    /// The hit cache's shape is written down twice — as Rust constants here and as WGSL constants in
    /// the shader that sizes its own writes from them, reflected into `shader_gen` — so this refuses
    /// a drift between the two.
    #[test]
    fn the_shader_and_the_cpu_agree_on_the_hit_cache_layout() {
        assert_eq!(shader_gen::HIT_RAYS, HIT_RAYS);
        assert_eq!(shader_gen::HIT_FACE_SHIFT, HIT_FACE_SHIFT);
        assert_eq!(shader_gen::HIT_FACE_BOUNDARY, HIT_FACE_BOUNDARY);
        assert_eq!(shader_gen::HIT_FACE_ESCAPED, HIT_FACE_ESCAPED);
        // The ray count is no longer a constant on either side — it is `params.flags.y`, a quality
        // axis — so what has to hold instead is the relation the cache's stride is derived from: the
        // budget divides the count wholly, at every value a preset can select. The full-quality end
        // of that is stated here, beside the buffer HIT_RAYS sizes.
        assert_eq!(
            QualityParams::FULL.gi_rays % HIT_RAYS,
            0,
            "the cache records every `gi_rays / HIT_RAYS`'th ray, so the budget must divide the \
             count wholly — `every_presets_gi_axes_satisfy_their_own_constraints` says so for the \
             other three presets",
        );
        // The packing must leave the cell index room for every cell `L2103` admits, and the face
        // code room for its seven values inside the same 32-bit word.
        const _: () = {
            assert!(1u64 << HIT_FACE_SHIFT >= 32_000_000);
            assert!(HIT_FACE_ESCAPED < 8 && HIT_FACE_SHIFT + 3 <= 32);
        };
    }

    /// **`gi_probe_scale` at `full` is the exact identity, and below it only ever removes probes.**
    ///
    /// The first half is the zero-golden-churn claim for this axis: a machine that was never told a
    /// quality must dispatch over the lattice `ludion-engine` sized, field for field, not a lattice
    /// that happens to round to the same numbers. The second is why the axis cannot breach the
    /// `L2103`/`L2105` budgets the engine already enforced on the authored spacing — it is stated as
    /// a property over the whole grid of counts rather than argued in prose.
    #[test]
    fn scaling_the_probe_spacing_is_the_identity_at_full_and_only_ever_coarsens() {
        let grid = slab_grid(6);
        for spacing in [0.5f32, 1.0, 2.0, 3.0, 4.0] {
            let authored = gi_data(&grid, spacing);
            assert_eq!(
                scaled_lattice(&authored, QualityParams::FULL.gi_probe_scale),
                authored,
                "`full` re-lays the authored lattice exactly, spacing and span included",
            );

            let mut previous = authored.count;
            for scale in [1.25f32, 1.5, 2.0, 3.0, 4.0] {
                let scaled = scaled_lattice(&authored, scale);
                assert_eq!(scaled.probe_spacing, spacing * scale);
                for axis in 0..3 {
                    assert!(
                        scaled.count[axis] <= previous[axis],
                        "a coarser spacing must never lay more probes: {:?} then {:?} at {scale}",
                        previous,
                        scaled.count,
                    );
                    assert!(
                        scaled.count[axis] >= 2,
                        "trilinear interpolation needs two probes per axis at every scale",
                    );
                    // The coarser lattice still covers the world box the authored one did, which is
                    // what makes it a cheaper estimate of the same volume rather than a smaller one.
                    let (span, authored_span) = (scaled.span.to_array(), authored.span.to_array());
                    assert!(
                        span[axis] >= authored_span[axis],
                        "the scaled lattice must still span the authored one: {span:?} vs \
                         {authored_span:?}",
                    );
                }
                previous = scaled.count;
            }
            // The strengths are the look and stay the scene's at every scale.
            let coarse = scaled_lattice(&authored, 2.0);
            assert_eq!(coarse.sky_visibility, authored.sky_visibility);
            assert_eq!(coarse.bounce, authored.bounce);
            assert_eq!(coarse.normal_bias, authored.normal_bias);
            assert_eq!(coarse.origin, authored.origin);
        }
        // And the scene-free half the graph relies on: the spacing cancels, so `PostChain::masked`
        // can answer the same question from the count alone.
        let authored = gi_data(&grid, 2.0);
        for scale in [1.0f32, 1.5, 2.0, 4.0] {
            assert_eq!(
                scaled_probe_count(authored.count, scale),
                scaled_lattice(&authored, scale).count,
            );
        }
    }

    /// The hit cache's memory line, as arithmetic rather than prose — the numbers the probe
    /// guardrail states, so neither can rot alone.
    #[test]
    fn the_hit_cache_costs_what_the_guardrail_comment_says() {
        // A district lattice, ~460 k probes: ~30 MB.
        let district = hit_cache_bytes([110, 38, 110]);
        assert!(
            (28..32).contains(&(district / 1_000_000)),
            "a district's hit cache is ~30 MB, not {} MB",
            district / 1_000_000,
        );
        // The derived cap fills one storage binding at most, and one probe more does not fit.
        let limit = engine_limits().max_storage_buffer_binding_size;
        let cap = u32::try_from(max_gi_probes()).unwrap();
        assert!(hit_cache_bytes([cap, 1, 1]) <= limit);
        assert!(hit_cache_bytes([cap + 1, 1, 1]) > limit);
    }

    /// **The bin oracle (`Plan/gi-wave3-dynamic-injection.md` §11 T8, static half).** The same scene
    /// baked through the same shader with the culled bin and with the degenerate all-lights-in-every-
    /// cell one must produce byte-identical volumes. That is the whole byte-identity claim of the
    /// bin's adoption: a light the bin drops was out of range of the cell being shaded, so its term
    /// was exactly `+0.0`, and the survivors keep their order.
    #[test]
    fn needs_gpu_a_binned_bake_and_a_degenerate_bin_write_the_same_bytes() {
        let Some(gpu) = skip_or_gpu("a_binned_bake_and_a_degenerate_bin_write_the_same_bytes")
        else {
            return;
        };
        let grid = slab_grid(6);
        let voxel_bake = VoxelBake::new();
        let voxel = voxel_bake.resolve(&gpu, Some(&grid)).expect("an upload");
        let mut gi = gi_data(&grid, 2.0);
        gi.bounce = 1.0;

        // Six torches spread across the slab's footprint at ranges well under the grid's 16 units —
        // the regime the bin exists for, where most cells see only some of them.
        let lights: Vec<PointLightData> = [
            (Vec3::new(2.0, 7.0, 2.0), Vec3::new(1.0, 0.6, 0.3)),
            (Vec3::new(14.0, 7.0, 2.0), Vec3::new(0.3, 1.0, 0.5)),
            (Vec3::new(2.0, 7.0, 14.0), Vec3::new(0.4, 0.5, 1.0)),
            (Vec3::new(14.0, 7.0, 14.0), Vec3::new(1.0, 1.0, 0.4)),
            (Vec3::new(8.0, 9.0, 8.0), Vec3::new(0.8, 0.8, 0.8)),
            (Vec3::new(8.0, 7.0, 2.0), Vec3::new(1.0, 0.2, 0.2)),
        ]
        .into_iter()
        .map(|(position, color)| point_light(position, color, 2.0, 4.0))
        .collect();

        // Non-vacuity, stated before the comparison: at the cells the bake actually shades — the
        // grid's own cells — the culled bin must both light some of them and drop lights at some of
        // them, or the two bakes below are the same loop wearing different names.
        let premultiplied_lights: Vec<Light> = lights.iter().map(premultiplied).collect();
        let bin = build_bin(&grid, grid.origin, &premultiplied_lights, BinBuild::Culled);
        assert_eq!(bin.table.len(), BIN_CELLS);
        let mut lit = 0usize;
        let mut culled_somewhere = 0usize;
        for z in 0..grid.extent[2] {
            for y in 0..grid.extent[1] {
                for x in 0..grid.extent[0] {
                    let centre = grid.origin
                        + Vec3::new(x as f32 + 0.5, y as f32 + 0.5, z as f32 + 0.5)
                            * grid.cell_size;
                    let held = bin.table[bin_cell_of(&bin.params, centre)][1] as usize;
                    lit += usize::from(held > 0);
                    culled_somewhere += usize::from(held < lights.len());
                }
            }
        }
        assert!(
            lit > 0 && culled_somewhere > 0,
            "of {} shaded cells, {lit} see a light and {culled_somewhere} see fewer than all {} — \
             the oracle needs both to be non-zero",
            grid.cell_count(),
            lights.len(),
        );

        let bake_with = |build: BinBuild| {
            let bake = GiBake::new(&gpu);
            bake.set_bin_build(build);
            bake.resolve(
                &gpu,
                Some(BakeInput {
                    grid: &grid,
                    origin: Vec3::ZERO,
                    gi: &gi,
                    albedo: &voxel.albedo,
                    occupancy: &voxel.emissive_occupancy,
                    lights: &lights,
                    spots: &[],
                    sun: None,
                    rays: FULL_RAYS,
                }),
            );
            let volumes = bake.cached_bounce().expect("a bounce bake");
            let mut read: Vec<Vec<[f32; 4]>> =
                volumes.iter().map(|t| read_probes(&gpu, t)).collect();
            read.push(read_probes(
                &gpu,
                &bake.cached_probes().expect("a visibility volume"),
            ));
            read
        };

        let culled = bake_with(BinBuild::Culled);
        let degenerate = bake_with(BinBuild::Degenerate);
        assert!(
            culled[0].iter().any(|probe| probe[0] > 0.0),
            "the lights must actually bounce, or the comparison below is two black volumes agreeing",
        );
        assert_eq!(
            culled, degenerate,
            "the binned bake must be byte-identical to the all-lights-in-every-cell oracle — a \
             difference is a conservatism hole in the bin",
        );
    }

    /// The lattice's probes inside the submit that starts at `first`.
    fn probes_in(count: [u32; 3], tile: [u32; 3], first: [u32; 3]) -> u64 {
        (0..3)
            .map(|a| u64::from(tile[a].min(count[a] - first[a])))
            .product()
    }

    /// Every probe lies in exactly one submit, and each submit's workgroups cover its probes.
    fn assert_tiles(count: [u32; 3], tile: [u32; 3]) {
        for a in 0..3 {
            assert!(tile[a] >= WORKGROUP[a], "{count:?}: {tile:?}");
            assert_eq!(tile[a] % WORKGROUP[a], 0, "{count:?}: {tile:?}");
        }
        let mut seen = vec![false; (count[0] * count[1] * count[2]) as usize];
        for (first, groups) in submit_boxes(count, tile) {
            let size: [u32; 3] = std::array::from_fn(|a| tile[a].min(count[a] - first[a]));
            for a in 0..3 {
                assert_eq!(groups[a], size[a].div_ceil(WORKGROUP[a]));
            }
            for z in first[2]..first[2] + size[2] {
                for y in first[1]..first[1] + size[1] {
                    for x in first[0]..first[0] + size[0] {
                        let at = (x + count[0] * (y + count[1] * z)) as usize;
                        assert!(!seen[at], "{count:?} @ {tile:?}: probe {x},{y},{z} twice");
                        seen[at] = true;
                    }
                }
            }
        }
        assert!(seen.iter().all(|&s| s), "{count:?} @ {tile:?}: a gap");
    }

    /// A wide, flat lattice has a layer far over the budget, so the z split alone cannot bound it.
    #[test]
    fn a_wide_flat_lattice_is_split_within_a_layer() {
        let count = [1024, 1024, 2];
        let rays = QualityParams::FULL.gi_rays;
        let tile = bake_submit_box(count, rays, BAKE_PROBE_RAYS_PER_SUBMIT, 1);
        for (first, _) in submit_boxes(count, tile) {
            let work = probes_in(count, tile, first) * u64::from(rays);
            assert!(
                work <= BAKE_PROBE_RAYS_PER_SUBMIT,
                "{work} probe-rays in the submit at {first:?} of {tile:?}",
            );
        }
    }

    /// Many lights in one bin divide the budget; a submit goes over it only as a single workgroup.
    #[test]
    fn a_crowded_bin_shrinks_the_submit_down_to_one_workgroup() {
        let weight = bake_ray_weight(10_000, true);
        assert_eq!(weight, 10_000u32.div_ceil(BAKE_LIGHTS_PER_BUDGETED_RAY));
        assert_eq!(
            bake_ray_weight(10_000, false),
            1,
            "no bounce reads no light"
        );
        assert_eq!(bake_ray_weight(0, true), 1);
        assert_eq!(bake_ray_weight(BAKE_LIGHTS_PER_BUDGETED_RAY, true), 1);
        assert_eq!(bake_ray_weight(BAKE_LIGHTS_PER_BUDGETED_RAY + 1, true), 2);

        for count in [[9, 9, 9], [180, 45, 180], [1024, 1024, 2]] {
            for rays in [16, 64] {
                let tile = bake_submit_box(count, rays, BAKE_PROBE_RAYS_PER_SUBMIT, weight);
                for (first, _) in submit_boxes(count, tile) {
                    let work = probes_in(count, tile, first) * u64::from(rays);
                    assert!(
                        work <= BAKE_PROBE_RAYS_PER_SUBMIT / u64::from(weight) || tile == WORKGROUP,
                        "{work} probe-rays at weight {weight} in {tile:?} of {count:?}",
                    );
                }
            }
        }
        // A budget below one workgroup still dispatches one.
        assert_eq!(bake_submit_box([1000, 1000, 40], 64, 1, weight), WORKGROUP);
    }

    /// Every submit of a bake over `count`: the march, the reach masks and the filter.
    fn bake_submits(count: [u32; 3], rays: u32, weight: u32) -> u32 {
        let boxes = |weight| {
            let tile = bake_submit_box(count, rays, BAKE_PROBE_RAYS_PER_SUBMIT, weight);
            submit_boxes(count, tile).count() as u32
        };
        boxes(weight) + boxes(1) * (1 + GI_FILTER_PASSES)
    }

    /// Plays a bake of `submits` submits: the waits made and the most submits in flight.
    fn play_bake(submits: u32) -> (u32, u32) {
        let (in_flight, most, waits) = (Cell::new(0u32), Cell::new(0u32), Cell::new(0u32));
        let mut bake = BakeSubmits::new(None);
        for _ in 0..submits {
            let going = bake.step(
                || {
                    in_flight.set(in_flight.get() + 1);
                    most.set(most.get().max(in_flight.get()));
                },
                || {
                    in_flight.set(0);
                    waits.set(waits.get() + 1);
                    Ok(())
                },
            );
            assert!(going);
        }
        (waits.get(), most.get())
    }

    #[test]
    fn a_long_bake_waits_often_enough_to_bound_the_submits_in_flight() {
        let weight = bake_ray_weight(10_000, true);
        let submits = bake_submits([1024, 1024, 2], FULL_RAYS, weight);
        assert_eq!(submits, 2_608);
        assert_eq!(play_bake(submits), (10, 256));
        assert_eq!(play_bake(32_768), (128, 256));
    }

    #[test]
    fn an_ordinary_bake_never_waits() {
        for count in [[16, 8, 16], [64, 16, 64], [128, 32, 128], [256, 24, 256]] {
            for lights in [0, 64, 256] {
                let submits = bake_submits(count, FULL_RAYS, bake_ray_weight(lights, true));
                assert_eq!(
                    play_bake(submits).0,
                    0,
                    "{count:?}, {lights} lights: {submits}"
                );
            }
        }
    }

    #[test]
    fn a_failed_wait_ends_the_bake() {
        let stall = || Diagnostic::new(code::RENDER_GPU_STALLED, "stalled");
        let submits = Cell::new(0u32);
        let mut bake = BakeSubmits::new(None);
        let going = (0..1000)
            .take_while(|_| bake.step(|| submits.set(submits.get() + 1), || Err(stall())))
            .count();
        assert_eq!((going, submits.get()), (255, 256));
        assert!(!bake.step(|| submits.set(submits.get() + 1), || Ok(())));
        assert_eq!(submits.get(), 256);
        assert_eq!(bake.failed.unwrap().code, code::RENDER_GPU_STALLED);

        let mut after = BakeSubmits::new(Some(stall()));
        assert!(!after.step(|| panic!("a stalled GPU is given nothing"), || Ok(())));
    }

    #[test]
    fn a_poll_error_that_is_no_timeout_fails_the_bake_as_l2005() {
        let mut bake = BakeSubmits::new(None);
        let submits = (0..1000)
            .take_while(|_| {
                bake.step(
                    || {},
                    || bake_wait_outcome(Ok(Err(wgpu::PollError::WrongSubmissionIndex(2, 1)))),
                )
            })
            .count();
        assert_eq!(submits, 255);
        let failed = bake.failed.expect("the bake failed");
        assert_eq!(failed.code, code::RENDER_READBACK_FAILED);
        assert!(
            failed.message.contains("bake did not finish"),
            "{}",
            failed.message
        );
    }

    #[test]
    fn the_march_box_shrinks_with_the_fullest_light_bin() {
        let grid = slab_grid(2);
        let lights: Vec<Light> = (0..BAKE_LIGHTS_PER_BUDGETED_RAY * 4)
            .map(|_| premultiplied(&point_light(Vec3::new(8.0, 6.0, 8.0), Vec3::ONE, 1.0, 4.0)))
            .collect();
        let bin = build_bin(&grid, grid.origin, &lights, BinBuild::Culled);
        let (count, budget) = ([64, 64, 64], 1 << 20);
        assert_eq!(
            march_submit_box(&bin, true, count, FULL_RAYS, budget),
            bake_submit_box(count, FULL_RAYS, budget, 4)
        );
        assert_eq!(
            march_submit_box(&bin, false, count, FULL_RAYS, budget),
            bake_submit_box(count, FULL_RAYS, budget, 1)
        );
        assert_ne!(
            bake_submit_box(count, FULL_RAYS, budget, 4),
            bake_submit_box(count, FULL_RAYS, budget, 1)
        );
    }

    #[test]
    fn the_submit_boxes_tile_the_lattice_exactly() {
        for count in [
            [9, 9, 9],
            [180, 45, 180],
            [7, 5, 13],
            [300, 300, 3],
            [1, 1, 1],
            [2, 131, 6],
            [131, 2, 7],
            [1025, 3, 2],
        ] {
            for budget in [1, 1 << 10, 1 << 16, BAKE_PROBE_RAYS_PER_SUBMIT, u64::MAX] {
                assert_tiles(count, bake_submit_box(count, 64, budget, 1));
            }
        }
    }

    /// A lattice whose first workgroup layer fits the budget, under up to
    /// [`BAKE_LIGHTS_PER_BUDGETED_RAY`] lights a bin, is split in z alone.
    #[test]
    fn a_lattice_whose_layer_fits_is_split_in_z_alone() {
        let z_depth = |count: [u32; 3], rays: u32, budget: u64| {
            let per_z = u64::from(count[0]) * u64::from(count[1]) * u64::from(rays);
            let fits = u32::try_from(budget / per_z).unwrap_or(u32::MAX) / 4 * 4;
            fits.clamp(4, count[2].next_multiple_of(4))
        };
        let presets = [
            QualityParams::FULL,
            QualityParams::HIGH,
            QualityParams::MEDIUM,
            QualityParams::LOW,
        ];
        let mut checked = 0;
        for count in [
            [9, 9, 9],
            [180, 45, 180],
            [7, 5, 13],
            [1, 1, 1],
            [181, 45, 7],
            [200, 200, 2],
        ] {
            for rays in presets.map(|p| p.gi_rays) {
                for budget in [1 << 16, BAKE_PROBE_RAYS_PER_SUBMIT, u64::MAX] {
                    let layer = u64::from(count[0])
                        * u64::from(count[1])
                        * u64::from(count[2].min(4))
                        * u64::from(rays);
                    if layer > budget {
                        continue;
                    }
                    for lights in 0..=BAKE_LIGHTS_PER_BUDGETED_RAY {
                        let weight = bake_ray_weight(lights, true);
                        let tile = bake_submit_box(count, rays, budget, weight);
                        let today = [
                            count[0].next_multiple_of(4),
                            count[1].next_multiple_of(4),
                            z_depth(count, rays, budget),
                        ];
                        assert_eq!(tile, today, "{count:?} {rays} rays, {lights} lights");
                    }
                    checked += 1;
                }
            }
        }
        assert!(checked >= 40, "the table must exercise the rule: {checked}");
        // Thinner than a workgroup: within the budget at its own depth, though not at four.
        let thin = [200, 200, 2];
        let tile = bake_submit_box(thin, 64, BAKE_PROBE_RAYS_PER_SUBMIT, 1);
        assert_eq!(submit_boxes(thin, tile).count(), 1, "{tile:?}");
    }

    /// **The split oracle.** Submitting the bake one workgroup layer at a time, or one workgroup at
    /// a time, writes exactly the bytes a single dispatch writes — visibility, bounce volumes, hit
    /// cache and reach mask — including the overhang of an axis that is not a whole number of
    /// workgroups.
    #[test]
    fn needs_gpu_a_slabbed_bake_writes_the_same_bytes_as_one_dispatch() {
        let Some(gpu) = skip_or_gpu("a_slabbed_bake_writes_the_same_bytes_as_one_dispatch") else {
            return;
        };
        let grid = slab_grid(6);
        let voxel_bake = VoxelBake::new();
        let voxel = voxel_bake.resolve(&gpu, Some(&grid)).expect("an upload");
        let mut gi = gi_data(&grid, 2.0);
        gi.bounce = 1.0;
        let lights: Vec<PointLightData> = [
            (Vec3::new(2.0, 7.0, 2.0), Vec3::new(1.0, 0.6, 0.3)),
            (Vec3::new(14.0, 7.0, 14.0), Vec3::new(0.3, 0.5, 1.0)),
            (Vec3::new(8.0, 9.0, 8.0), Vec3::new(0.8, 0.8, 0.8)),
        ]
        .into_iter()
        .map(|(position, color)| point_light(position, color, 2.0, 4.0))
        .collect();

        let one_layer = u64::from(gi.count[0])
            * u64::from(gi.count[1])
            * u64::from(FULL_RAYS)
            * u64::from(WORKGROUP[2]);
        assert_eq!(
            bake_submit_box(gi.count, FULL_RAYS, one_layer, 1)[2],
            WORKGROUP[2],
        );
        let one_workgroup = bake_submit_box(gi.count, FULL_RAYS, 1, 1);
        assert_eq!(one_workgroup, WORKGROUP);
        for (probes, step) in gi.count.into_iter().zip(WORKGROUP) {
            assert!(
                probes > step && !probes.is_multiple_of(step),
                "every axis must split and leave an overhang for the guard to discard: {:?}",
                gi.count,
            );
        }

        let bake_with = |budget: u64| {
            let bake = GiBake::new(&gpu);
            bake.set_submit_budget(budget);
            bake.resolve(
                &gpu,
                Some(BakeInput {
                    grid: &grid,
                    origin: Vec3::ZERO,
                    gi: &gi,
                    albedo: &voxel.albedo,
                    occupancy: &voxel.emissive_occupancy,
                    lights: &lights,
                    spots: &[],
                    sun: None,
                    rays: FULL_RAYS,
                }),
            );
            let volumes = bake.cached_bounce().expect("a bounce bake");
            let mut read: Vec<Vec<[f32; 4]>> =
                volumes.iter().map(|t| read_probes(&gpu, t)).collect();
            read.push(read_probes(
                &gpu,
                &bake.cached_probes().expect("a visibility volume"),
            ));
            let probes = (gi.count[0] * gi.count[1] * gi.count[2]) as usize;
            let hits = read_buffer_u32(
                &gpu,
                &bake.cached_hits().expect("a bounce bake caches its hits"),
                probes * HIT_RAYS as usize,
            );
            let reach = read_buffer_u32(
                &gpu,
                &bake.cached_reach().expect("a bake caches its reach masks"),
                probes,
            );
            (read, hits, reach)
        };

        let whole = bake_with(u64::MAX);
        assert!(
            whole.0[0].iter().any(|probe| probe[0] > 0.0),
            "the lights must actually bounce, or the comparison below is black agreeing with black",
        );
        assert!(whole.1.iter().any(|&word| word != 0));
        for budget in [one_layer, 1] {
            let split = bake_with(budget);
            assert_eq!(whole.0, split.0, "budget {budget} moved a volume byte");
            assert_eq!(whole.1, split.1, "budget {budget} moved a hit-cache word");
            assert_eq!(whole.2, split.2, "budget {budget} moved a reach mask");
        }
    }

    /// **The exclusion is exact (§11 T5a).** A marked light is filtered out by
    /// [`static_lights`], and the volumes that result are byte-identical to a bake of the same scene
    /// with that light deleted outright — not merely similar. The third bake, with the same light
    /// left unmarked, is the non-vacuity guard: it must differ, or the fixture is proving nothing.
    #[test]
    fn needs_gpu_a_marked_light_leaves_the_bake_exactly() {
        let Some(gpu) = skip_or_gpu("a_marked_light_leaves_the_bake_exactly") else {
            return;
        };
        let grid = slab_grid(6);
        let voxel_bake = VoxelBake::new();
        let voxel = voxel_bake.resolve(&gpu, Some(&grid)).expect("an upload");
        let mut gi = gi_data(&grid, 2.0);
        gi.bounce = 1.0;

        let torch = point_light(Vec3::new(4.0, 7.0, 4.0), Vec3::new(1.0, 0.6, 0.3), 2.0, 6.0);
        let mut lamp = point_light(
            Vec3::new(11.0, 7.0, 11.0),
            Vec3::new(0.3, 0.5, 1.0),
            2.0,
            6.0,
        );
        lamp.dynamic = true;

        let bake_of = |lights: &[PointLightData]| {
            let bake = GiBake::new(&gpu);
            bake.resolve(
                &gpu,
                Some(BakeInput {
                    grid: &grid,
                    origin: Vec3::ZERO,
                    gi: &gi,
                    albedo: &voxel.albedo,
                    occupancy: &voxel.emissive_occupancy,
                    lights,
                    spots: &[],
                    sun: None,
                    rays: FULL_RAYS,
                }),
            );
            let volumes = bake.cached_bounce().expect("a bounce bake");
            volumes
                .iter()
                .map(|t| read_probes(&gpu, t))
                .collect::<Vec<_>>()
        };

        let mixed = [torch, lamp];
        let filtered = static_lights(&mixed, &[]);
        assert_eq!(filtered, vec![torch], "the marker is what the filter reads");

        let with_marked = bake_of(&filtered);
        let deleted = bake_of(&[torch]);
        assert_eq!(
            with_marked, deleted,
            "a marked light must leave the bake exactly — the volumes are the deleted-light bake's",
        );

        let mut unmarked_lamp = lamp;
        unmarked_lamp.dynamic = false;
        let both = bake_of(&[torch, unmarked_lamp]);
        assert_ne!(
            both, deleted,
            "the lamp must actually change the bake when it is unmarked, or the exclusion above is \
             a comparison of a light against itself",
        );
    }

    /// **The thrash fix, both halves (§11 T5c).** Moving a *marked* light is a bake cache hit — its
    /// motion never reaches the lights signature — while moving an unmarked one still re-bakes, the
    /// documented consequence that stays a decision rather than drifting into a bug.
    #[test]
    fn needs_gpu_moving_a_marked_light_is_a_cache_hit_and_moving_an_unmarked_one_is_not() {
        let Some(gpu) =
            skip_or_gpu("moving_a_marked_light_is_a_cache_hit_and_moving_an_unmarked_one_is_not")
        else {
            return;
        };
        let grid = slab_grid(6);
        let voxel_bake = VoxelBake::new();
        let voxel = voxel_bake.resolve(&gpu, Some(&grid)).expect("an upload");
        let bake = GiBake::new(&gpu);
        let mut gi = gi_data(&grid, 4.0);
        gi.bounce = 1.0;

        let run = |lights: &[PointLightData]| {
            let statics = static_lights(lights, &[]);
            bake.resolve(
                &gpu,
                Some(BakeInput {
                    grid: &grid,
                    origin: Vec3::ZERO,
                    gi: &gi,
                    albedo: &voxel.albedo,
                    occupancy: &voxel.emissive_occupancy,
                    lights: &statics,
                    spots: &[],
                    sun: None,
                    rays: FULL_RAYS,
                }),
            );
        };

        let torch = point_light(Vec3::new(4.0, 7.0, 4.0), Vec3::ONE, 2.0, 6.0);
        let mut lamp = point_light(Vec3::new(11.0, 7.0, 11.0), Vec3::ONE, 2.0, 6.0);
        lamp.dynamic = true;

        let mut lights = [torch, lamp];
        run(&lights);
        assert_eq!(bake.bake_count(), 1, "the first resolve bakes");

        for step in 1..=4 {
            lights[1].position.x += 0.75;
            lights[1].position.z -= 0.5;
            run(&lights);
            assert_eq!(
                bake.bake_count(),
                1,
                "step {step}: a marked light a system moves must invalidate nothing",
            );
        }

        lights[0].position.x += 0.75;
        run(&lights);
        assert_eq!(
            bake.bake_count(),
            2,
            "an unmarked light still re-bakes when it moves — the documented consequence, asserted \
             so it stays a decision",
        );
    }

    /// **The hold, and every transition through it.** A held bake serves the volumes it already has
    /// for a key it was not baked under and says so; a world that returns to the held baseline is a
    /// real key hit and is honestly not stale; releasing the hold for one frame (what
    /// `Engine::gi_rebake_now` does) re-bakes and makes the current world the new baseline.
    ///
    /// Asserted on [`GiBake::bake_count`] — the dispatch itself — so "held" means *no GPU work*,
    /// not merely the same volume reproduced.
    #[test]
    fn needs_gpu_a_held_bake_serves_the_cached_volumes_and_reports_stale() {
        let Some(gpu) = skip_or_gpu("a_held_bake_serves_the_cached_volumes_and_reports_stale")
        else {
            return;
        };
        let grid = slab_grid(6);
        let voxel_bake = VoxelBake::new();
        let voxel = voxel_bake.resolve(&gpu, Some(&grid)).expect("an upload");
        let gi = gi_data(&grid, 4.0);
        let run = |bake: &GiBake, lights: &[PointLightData]| {
            bake.resolve(
                &gpu,
                Some(BakeInput {
                    grid: &grid,
                    origin: Vec3::ZERO,
                    gi: &gi,
                    albedo: &voxel.albedo,
                    occupancy: &voxel.emissive_occupancy,
                    lights,
                    spots: &[],
                    sun: None,
                    rays: FULL_RAYS,
                }),
            );
        };

        let baseline = [point_light(Vec3::new(4.0, 7.0, 4.0), Vec3::ONE, 2.0, 6.0)];
        let mut moved = baseline;
        moved[0].position.x += 3.0;

        let mut bake = GiBake::new(&gpu);
        run(&bake, &baseline);
        assert_eq!(bake.bake_count(), 1, "the first resolve bakes");
        assert!(
            !bake.stale(),
            "a fresh bake of the current world is not stale"
        );

        bake.set_hold(true);
        run(&bake, &moved);
        assert_eq!(
            bake.bake_count(),
            1,
            "a held key miss must serve the cached volumes, not dispatch",
        );
        assert!(bake.stale(), "and must report that they are held");

        // Not latched: the comparison runs every frame, so a world back at the baseline is clean.
        run(&bake, &baseline);
        assert_eq!(bake.bake_count(), 1, "the baseline is a real cache hit");
        assert!(
            !bake.stale(),
            "a world returned to the held baseline is honestly not stale",
        );

        // The rebake: one frame with the hold suppressed refreshes the cache, and what it bakes is
        // the new baseline — holding again over the same world is a hit, not a held serve.
        bake.set_hold(false);
        run(&bake, &moved);
        assert_eq!(bake.bake_count(), 2, "a suppressed hold re-bakes");
        assert!(!bake.stale());
        bake.set_hold(true);
        run(&bake, &moved);
        assert_eq!(bake.bake_count(), 2, "the rebake became the new baseline");
        assert!(!bake.stale());
    }

    /// A *first* bake is never held: there is nothing cached to serve, and an unlit frame would be a
    /// worse answer than a stale one. So a renderer that starts held still bakes once — which is
    /// what makes `scene.load` under a hold cost exactly one bake and no more.
    #[test]
    fn needs_gpu_a_first_bake_under_a_hold_still_bakes() {
        let Some(gpu) = skip_or_gpu("a_first_bake_under_a_hold_still_bakes") else {
            return;
        };
        let grid = slab_grid(6);
        let voxel_bake = VoxelBake::new();
        let voxel = voxel_bake.resolve(&gpu, Some(&grid)).expect("an upload");
        let gi = gi_data(&grid, 4.0);

        let mut bake = GiBake::new(&gpu);
        bake.set_hold(true);
        bake.resolve(
            &gpu,
            Some(BakeInput {
                grid: &grid,
                origin: Vec3::ZERO,
                gi: &gi,
                albedo: &voxel.albedo,
                occupancy: &voxel.emissive_occupancy,
                lights: &[],
                spots: &[],
                sun: None,
                rays: FULL_RAYS,
            }),
        );
        assert_eq!(bake.bake_count(), 1, "an empty cache cannot be held");
        assert!(!bake.stale(), "and what it baked is the current world");

        // Losing the `GiVolume` clears the flag rather than leaving the last answer standing.
        bake.resolve(&gpu, None);
        assert!(!bake.stale());
    }

    /// **A hold serves a content miss, never a structural one.** Bounce switching on, the ray count
    /// and the probe spacing each change what a bake *is* — a held bounce-off bake has no hit cache
    /// for `gi_inject` to read, and a held bake at another count or spacing is the wrong lattice —
    /// so each re-bakes under a hold, while a moved light (content) is still served stale.
    #[test]
    fn needs_gpu_a_hold_never_serves_a_structural_miss() {
        let Some(gpu) = skip_or_gpu("a_hold_never_serves_a_structural_miss") else {
            return;
        };
        let grid = slab_grid(6);
        let voxel_bake = VoxelBake::new();
        let voxel = voxel_bake.resolve(&gpu, Some(&grid)).expect("an upload");
        let mut bake = GiBake::new(&gpu);
        let baseline = [point_light(Vec3::new(4.0, 7.0, 4.0), Vec3::ONE, 2.0, 6.0)];
        let run = |bake: &GiBake, gi: &GiData, lights: &[PointLightData], rays: u32| {
            bake.resolve(
                &gpu,
                Some(BakeInput {
                    grid: &grid,
                    origin: Vec3::ZERO,
                    gi,
                    albedo: &voxel.albedo,
                    occupancy: &voxel.emissive_occupancy,
                    lights,
                    spots: &[],
                    sun: None,
                    rays,
                }),
            )
        };

        let mut gi = gi_data(&grid, 4.0);
        gi.bounce = 0.0;
        run(&bake, &gi, &baseline, FULL_RAYS);
        assert_eq!(bake.bake_count(), 1);
        bake.set_hold(true);

        gi.bounce = 1.0;
        let bounced = run(&bake, &gi, &baseline, FULL_RAYS);
        assert_eq!(
            bake.bake_count(),
            2,
            "bounce switching on is structural: a held bounce-off bake has no hit cache to serve",
        );
        assert!(!bake.stale());
        assert!(
            bounced.hits.is_some(),
            "a bounce bake carries its hit cache"
        );

        let mut moved = baseline;
        moved[0].position.x += 3.0;
        run(&bake, &gi, &moved, FULL_RAYS);
        assert_eq!(bake.bake_count(), 2, "a moved light is content: still held");
        assert!(bake.stale());

        let lowered = run(&bake, &gi, &baseline, QualityParams::LOW.gi_rays);
        assert_eq!(
            bake.bake_count(),
            3,
            "a changed ray count re-bakes under a hold"
        );
        assert!(!bake.stale());
        assert_eq!(lowered.rays, QualityParams::LOW.gi_rays);

        let fine = {
            let mut fine = gi_data(&grid, 2.0);
            fine.bounce = 1.0;
            fine
        };
        run(&bake, &fine, &baseline, QualityParams::LOW.gi_rays);
        assert_eq!(
            bake.bake_count(),
            4,
            "a changed probe spacing re-bakes under a hold"
        );
        assert!(!bake.stale());
    }

    /// The hit cache records this march's own answers: inside a sealed emissive shell every prefix
    /// ray hits a cell of that shell, and on an empty grid every one escapes. This is what a later
    /// per-frame gather replays, so a cache full of escapes (or of garbage from an unwritten buried
    /// probe) would silently produce no dynamic light at all.
    #[test]
    fn needs_gpu_the_hit_cache_records_the_marchs_own_answers() {
        let Some(gpu) = skip_or_gpu("the_hit_cache_records_the_marchs_own_answers") else {
            return;
        };
        let voxel_bake = VoxelBake::new();
        let cache_of = |grid: &WorldVoxelGrid, gi: &GiData| {
            let voxel = voxel_bake.resolve(&gpu, Some(grid)).expect("an upload");
            let bake = GiBake::new(&gpu);
            // The cache holds the march's own answers; the volumes' filter is not under test.
            bake.set_filter_passes(0);
            let resolved = bake.resolve(
                &gpu,
                Some(BakeInput {
                    grid,
                    origin: Vec3::ZERO,
                    gi,
                    albedo: &voxel.albedo,
                    occupancy: &voxel.emissive_occupancy,
                    lights: &[],
                    spots: &[],
                    sun: None,
                    rays: FULL_RAYS,
                }),
            );
            assert!(
                resolved.hits.is_some(),
                "a bounce bake hands its hit cache out on the resolved frame",
            );
            let probes = (gi.count[0] * gi.count[1] * gi.count[2]) as usize;
            read_buffer_u32(
                &gpu,
                &bake.cached_hits().expect("a bounce bake caches its hits"),
                probes * HIT_RAYS as usize,
            )
        };

        let shell = shell_grid(2.0);
        let mut gi = gi_data(&shell, 4.0);
        gi.bounce = 1.0;
        assert_eq!(gi.count, [3, 3, 3]);
        let cache = cache_of(&shell, &gi);
        assert_eq!(cache.len(), 27 * HIT_RAYS as usize);
        // Probe (1, 1, 1) — world (4, 4, 4), the shell's interior centre: every ray meets the skin.
        let center = (1 + 3 * (1 + 3)) * HIT_RAYS as usize;
        for (k, &word) in cache[center..center + HIT_RAYS as usize].iter().enumerate() {
            let face = word >> HIT_FACE_SHIFT;
            assert!(
                face < HIT_FACE_ESCAPED,
                "ray {k} from a probe sealed inside a shell cannot escape; word {word:#x}",
            );
            assert!(
                (word & ((1 << HIT_FACE_SHIFT) - 1)) < shell.cell_count() as u32,
                "ray {k}'s cell index must address a real cell",
            );
        }

        let empty = slab_grid(0);
        let mut gi = gi_data(&empty, 4.0);
        gi.bounce = 1.0;
        let cache = cache_of(&empty, &gi);
        assert!(
            cache
                .iter()
                .all(|&word| word == HIT_FACE_ESCAPED << HIT_FACE_SHIFT),
            "every ray escapes an empty grid, so every cache word is the escape code",
        );
    }

    /// A grid of `extent` unit cells from `world(x, y, z)`: `None` is free, `Some(emissive)` is a solid
    /// cell of albedo `1.0` radiating `emissive`.
    fn grid_of(extent: [u32; 3], world: impl Fn(u32, u32, u32) -> Option<f32>) -> WorldVoxelGrid {
        let total = (extent[0] * extent[1] * extent[2]) as usize;
        let mut occupancy = vec![false; total];
        let mut emissive = vec![0.0; total];
        for z in 0..extent[2] {
            for y in 0..extent[1] {
                for x in 0..extent[0] {
                    let flat = (x + extent[0] * (y + extent[1] * z)) as usize;
                    if let Some(e) = world(x, y, z) {
                        occupancy[flat] = true;
                        emissive[flat] = e;
                    }
                }
            }
        }
        WorldVoxelGrid {
            origin: Vec3::ZERO,
            cell_size: 1.0,
            extent,
            occupancy,
            albedo: vec![[1.0, 1.0, 1.0, 1.0]; total],
            emissive,
            hash: 0,
        }
        .sealed()
    }

    /// Bakes `grid` with bounce on over the lattice `gi` (its `bounce` is set here), at the given
    /// filter pass count, and reads back the visibility volume and the three bounce volumes.
    fn bake_volumes(
        gpu: &Gpu,
        grid: &WorldVoxelGrid,
        mut gi: GiData,
        passes: u32,
    ) -> (Vec<[f32; 4]>, [Vec<[f32; 4]>; 3]) {
        gi.bounce = 1.0;
        let voxel = VoxelBake::new()
            .resolve(gpu, Some(grid))
            .expect("an upload");
        let bake = GiBake::new(gpu);
        bake.set_filter_passes(passes);
        bake.resolve(
            gpu,
            Some(BakeInput {
                grid,
                origin: Vec3::ZERO,
                gi: &gi,
                albedo: &voxel.albedo,
                occupancy: &voxel.emissive_occupancy,
                lights: &[],
                spots: &[],
                sun: None,
                rays: FULL_RAYS,
            }),
        );
        let vis = read_probes(gpu, &bake.cached_probes().expect("a visibility volume"));
        let bounce = bake.cached_bounce().expect("a bounce bake");
        (vis, std::array::from_fn(|c| read_probes(gpu, &bounce[c])))
    }

    /// **The filter's weights.** Driven alone on a synthetic volume over an empty grid, with one
    /// probe at `1.0` and the rest at `0.0`, one pass spreads it by the 3×3×3 tent: the centre keeps
    /// `8/64` and a face neighbour gets `4/64`, an edge neighbour `2/64`, a corner `1/64`. Every one is
    /// exact in f16.
    #[test]
    fn needs_gpu_the_filter_spreads_a_spike_by_the_tent_weights() {
        let Some(gpu) = skip_or_gpu("the_filter_spreads_a_spike_by_the_tent_weights") else {
            return;
        };
        let grid = slab_grid(0);
        let voxel = VoxelBake::new()
            .resolve(&gpu, Some(&grid))
            .expect("an upload");
        let occupancy = voxel
            .emissive_occupancy
            .create_view(&wgpu::TextureViewDescriptor {
                dimension: Some(wgpu::TextureViewDimension::D3),
                ..Default::default()
            });
        let count = [5u32, 5, 5];
        let size = wgpu::Extent3d {
            width: count[0],
            height: count[1],
            depth_or_array_layers: count[2],
        };
        // `probe_volume` has no `COPY_DST`; this one is uploaded to.
        let spike = gpu.device().create_texture(&wgpu::TextureDescriptor {
            label: Some("filter spike"),
            size,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D3,
            format: PROBE_FORMAT,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let texel = |v: f32| -> [u8; 8] {
            // 1.0 and 0.0 are the only values written; their f16 bits are 0x3C00 and 0.
            let bits: u16 = if v == 0.0 { 0 } else { 0x3C00 };
            let mut out = [0u8; 8];
            out[..2].copy_from_slice(&bits.to_le_bytes());
            out
        };
        let mut data = Vec::new();
        for z in 0..5 {
            for y in 0..5 {
                for x in 0..5 {
                    data.extend_from_slice(&texel(f32::from(u8::from([x, y, z] == [2, 2, 2]))));
                }
            }
        }
        gpu.queue().write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &spike,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            &data,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(5 * 8),
                rows_per_image: Some(5),
            },
            size,
        );

        let mut params = GiBakeParams::zeroed();
        params.grid = [0.0, 0.0, 0.0, 1.0];
        params.probe = [4.0, 4.0, 4.0, 2.0];
        params.counts = [5, 5, 5, 0];
        params.flags = [0, FULL_RAYS, 0, 0];
        let bake = GiBake::new(&gpu);
        let reach = gpu.device().create_buffer(&wgpu::BufferDescriptor {
            label: Some("spike reach"),
            size: 5 * 5 * 5 * 4,
            usage: wgpu::BufferUsages::STORAGE,
            mapped_at_creation: false,
        });
        let mut submits = BakeSubmits::new(None);
        let tile = [8, 8, 8];
        bake.write_reach(&gpu, &mut submits, &params, &occupancy, &reach, count, tile);
        let (out, bounce) = bake.smooth(
            &gpu,
            &mut submits,
            &params,
            &reach,
            count,
            tile,
            1,
            (spike, None),
        );
        assert!(bounce.is_none(), "no bounce in, none out");
        let probes = read_probes(&gpu, &out);
        let at = |x: usize, y: usize, z: usize| probes[x + 5 * (y + 5 * z)][0];
        assert_eq!(at(2, 2, 2), 8.0 / 64.0, "the centre");
        assert_eq!(at(3, 2, 2), 4.0 / 64.0, "a face neighbour");
        assert_eq!(at(2, 1, 2), 4.0 / 64.0, "a face neighbour on another axis");
        assert_eq!(at(3, 3, 2), 2.0 / 64.0, "an edge neighbour");
        assert_eq!(at(3, 3, 3), 1.0 / 64.0, "a corner neighbour");
        assert_eq!(at(4, 2, 2), 0.0, "two probes out is outside the footprint");
    }

    /// **The leak gate.** A one-cell wall splits a box in two and an emitter lights one half. The
    /// probes straddling the wall are free-celled and two cells apart, so only the filter's segment
    /// samples can tell the wall is between them: every probe in the dark half must read bounce
    /// exactly `0.0` with the filter on, while the lit half (the control) is non-zero.
    #[test]
    fn needs_gpu_the_filter_never_crosses_a_wall() {
        let Some(gpu) = skip_or_gpu("the_filter_never_crosses_a_wall") else {
            return;
        };
        let grid = grid_of([16, 8, 8], |x, y, z| {
            if x == 7 {
                Some(0.0)
            } else if (1..=2).contains(&x) && (3..=4).contains(&y) && (3..=4).contains(&z) {
                Some(6.0)
            } else {
                None
            }
        });
        let mut gi = gi_data(&grid, 2.0);
        // Probes at 0.5 + 2k: 6.5 and 8.5 are free-celled and the wall (cell 7) is between them.
        gi.origin = Vec3::splat(0.5);
        gi.count = [8, 4, 4];
        let (_, bounce) = bake_volumes(&gpu, &grid, gi, 2);
        let lit_max = bounce[0]
            .iter()
            .enumerate()
            .filter(|(i, _)| i % 8 <= 3)
            .map(|(_, p)| p[0])
            .fold(0.0f32, f32::max);
        assert!(lit_max > 0.0, "the control half is lit");
        for (c, channel) in bounce.iter().enumerate() {
            for (i, probe) in channel.iter().enumerate() {
                let x = i % 8;
                if x >= 4 {
                    assert_eq!(
                        *probe, [0.0; 4],
                        "channel {c} probe x={x} (flat {i}) is behind the wall and must stay dark"
                    );
                }
            }
        }
    }

    /// One bright cell in a closed box, probed every unit: the worst ratio, over interior probes at
    /// least two spacings from the emitter, of a probe's bounce DC to the mean of its 26 neighbours'.
    /// A smooth wash stays near 1; an isolated probe (a spoke or a patch) reads many times its
    /// neighbours', or any value against neighbours that are all dark. Also returns the dark
    /// fraction of a shell around the emitter.
    fn emitter_isolation(gpu: &Gpu, passes: u32) -> (f32, f32) {
        const N: u32 = 32;
        let grid = grid_of([N, N, N], |x, y, z| {
            if [x, y, z] == [16, 16, 16] {
                Some(40.0)
            } else if x == 0 || y == 0 || z == 0 || x == N - 1 || y == N - 1 || z == N - 1 {
                Some(0.0)
            } else {
                None
            }
        });
        let gi = gi_data(&grid, 1.0);
        let n = gi.count[0] as usize;
        let (_, bounce) = bake_volumes(gpu, &grid, gi, passes);
        let dc = |x: usize, y: usize, z: usize| bounce[0][x + n * (y + n * z)][0];
        let mut worst = 0.0f32;
        for z in 2..=n - 3 {
            for y in 2..=n - 3 {
                for x in 2..=n - 3 {
                    let far = x.abs_diff(16).max(y.abs_diff(16)).max(z.abs_diff(16));
                    if far < 2 {
                        continue;
                    }
                    let mut sum = 0.0;
                    for (dx, dy, dz) in itertools3() {
                        sum += dc(x + dx - 1, y + dy - 1, z + dz - 1);
                    }
                    let mean = (sum - dc(x, y, z)) / 26.0;
                    worst = worst.max(dc(x, y, z) / mean.max(1e-6));
                }
            }
        }
        // The same emitter seen from every direction: the fraction of the probes 9 to 11 cells out
        // that read under a quarter of that shell's mean. Nothing about a point emitter depends on
        // direction but the cube's own projected area, so the gaps between spokes (or between the
        // blobs the filter leaves them as) show up here even where no single probe is isolated.
        let centre = Vec3::splat(16.5);
        let shell: Vec<f32> = (0..n * n * n)
            .filter(|i| {
                let p = Vec3::new((i % n) as f32, ((i / n) % n) as f32, (i / (n * n)) as f32);
                (9.0..=11.0).contains(&p.distance(centre))
            })
            .map(|i| bounce[0][i][0])
            .collect();
        let mean = shell.iter().sum::<f32>() / shell.len() as f32;
        let dark = shell.iter().filter(|v| **v < 0.25 * mean).count();
        (worst, dark as f32 / shell.len() as f32)
    }

    /// The 27 offsets of a 3×3×3 block, as `0..3` triples.
    fn itertools3() -> impl Iterator<Item = (usize, usize, usize)> {
        (0..27).map(|i| (i % 3, (i / 3) % 3, i / 9))
    }

    /// **The smoothness gate** (request 0035 part B). A one-cell emitter in a 32-cell box is narrower
    /// than one ray's solid angle, so with every probe tracing the same 64 directions only the probes
    /// on straight lines from it ("spokes") see it, each by a whole ray's share, and their neighbours
    /// stay dark. [`emitter_isolation`] measures the worst isolated probe and the fraction of a shell
    /// 9 to 11 cells out that reads under a quarter of the shell's mean (the gaps between spokes), in
    /// the four configurations, on the M5:
    ///
    /// | rotation | filter | worst isolation | dark shell fraction |
    /// |---|---|---|---|
    /// | none | none | 13.0 | 0.925 |
    /// | none | 2 passes | 1.69 | 0.100 |
    /// | per probe | none | 625000 (neighbours all dark) | 0.925 |
    /// | per probe | 2 passes | 2.19 | 0.047 |
    ///
    /// The first two rows were measured with `probe_azimuth` temporarily returning `0.0`. The filter
    /// does most of the smoothing and the rotation halves the gaps it leaves: without it the filtered
    /// spokes survive as blobs on the shell's rays. The rotation alone only turns spokes into noise.
    /// Its price is residual noise in the far field, which is why the worst isolation of the
    /// shipped path (2.19) sits above the filter-only row's (1.69). The limits sit between the shipped and
    /// the next-worse row of each column.
    #[test]
    fn needs_gpu_a_small_emitter_bakes_no_isolated_probe() {
        let Some(gpu) = skip_or_gpu("a_small_emitter_bakes_no_isolated_probe") else {
            return;
        };
        let (raw, raw_dark) = emitter_isolation(&gpu, 0);
        let (filtered, dark) = emitter_isolation(&gpu, GI_FILTER_PASSES);
        eprintln!(
            "emitter isolation: no filter {raw:.3} dark {raw_dark:.3}, filtered {filtered:.3} dark {dark:.3}"
        );
        assert!(
            filtered < ISOLATION_LIMIT,
            "a one-cell emitter left a probe at {filtered:.2}x its neighbours' mean (raw march {raw:.2}x)"
        );
        assert!(
            dark < DARK_LIMIT,
            "{dark:.3} of the shell around a one-cell emitter reads dark (raw march {raw_dark:.3})"
        );
    }

    /// **The pin for the sampling mapping.** Every probe-volume reader computes
    /// `uv = (world - origin) * scale`; with `count` texels, texel `i`'s centre is at
    /// `uv = (i + 0.5) / count`, so probe `i` must land exactly there, and the lattice ends at
    /// `0.5 / count` and `1 - 0.5 / count` rather than on the texture's edges.
    #[test]
    fn probe_sampling_puts_every_probe_on_its_texel_centre() {
        for (count, spacing) in [([2u32, 2, 2], 2.0f32), ([9, 7, 9], 2.0), ([5, 3, 4], 0.3)] {
            let gi = GiData {
                probe_spacing: spacing,
                normal_bias: 0.25,
                sky_visibility: 1.0,
                bounce: 0.0,
                count,
                origin: Vec3::new(-3.0, 1.5, 7.25),
                span: Vec3::new(
                    (count[0] - 1) as f32 * spacing,
                    (count[1] - 1) as f32 * spacing,
                    (count[2] - 1) as f32 * spacing,
                ),
            };
            let (origin, scale) = probe_sampling(&gi);
            for axis in 0..3 {
                let n = count[axis] as f32;
                for i in [0, count[axis] / 2, count[axis] - 1] {
                    let world = gi.origin[axis] + i as f32 * spacing;
                    let uv = (world - origin[axis]) * scale[axis];
                    assert!(
                        (uv * n - 0.5 - i as f32).abs() < 1e-4,
                        "axis {axis} of {count:?} at spacing {spacing}: probe {i} sampled at texel \
                         coordinate {}",
                        uv * n - 0.5,
                    );
                }
                let end = (gi.origin[axis] + (count[axis] - 1) as f32 * spacing - origin[axis])
                    * scale[axis];
                let start = (gi.origin[axis] - origin[axis]) * scale[axis];
                assert!((start - 0.5 / n).abs() < 1e-5 && (end - (1.0 - 0.5 / n)).abs() < 1e-5);
            }
        }
    }

    /// The bit of a reachability mask for the neighbour at offset `(dx, dy, dz)`.
    fn reach_bit(dx: i32, dy: i32, dz: i32) -> u32 {
        1 << ((dx + 1) + 3 * (dy + 1) + 9 * (dz + 1))
    }

    /// **The mask's rule, hand-checked on four probes.** A full wall at cell `x = 7` and a solid block
    /// at cells `x 10..=15, y z 1..=6`, probed at `0.5 + 2k`: a probe by the wall must not see across
    /// it but sees the way back; a lattice corner sees only its in-lattice octant; a probe buried
    /// deeper than the push-out reaches keeps the centre bit alone, and a probe next to it has its
    /// bit towards the buried one clear.
    #[test]
    fn needs_gpu_the_reach_mask_matches_the_inline_rule() {
        let Some(gpu) = skip_or_gpu("the_reach_mask_matches_the_inline_rule") else {
            return;
        };
        let grid = grid_of([16, 8, 8], |x, y, z| {
            if x == 7 || ((10..=15).contains(&x) && (1..=6).contains(&y) && (1..=6).contains(&z)) {
                Some(0.0)
            } else {
                None
            }
        });
        let mut gi = gi_data(&grid, 2.0);
        gi.origin = Vec3::splat(0.5);
        gi.count = [8, 4, 4];
        gi.bounce = 1.0;
        let voxel = VoxelBake::new()
            .resolve(&gpu, Some(&grid))
            .expect("an upload");
        let bake = GiBake::new(&gpu);
        bake.resolve(
            &gpu,
            Some(BakeInput {
                grid: &grid,
                origin: Vec3::ZERO,
                gi: &gi,
                albedo: &voxel.albedo,
                occupancy: &voxel.emissive_occupancy,
                lights: &[],
                spots: &[],
                sun: None,
                rays: FULL_RAYS,
            }),
        );
        let masks = read_buffer_u32(&gpu, &bake.cached_reach().expect("a bake"), 8 * 4 * 4);
        let mask = |x: usize, y: usize, z: usize| masks[x + 8 * (y + 4 * z)];

        let by_wall = mask(3, 0, 0);
        assert_eq!(
            by_wall & reach_bit(1, 0, 0),
            0,
            "the wall is between 6.5 and 8.5"
        );
        assert_ne!(by_wall & reach_bit(-1, 0, 0), 0, "the way back is open");
        assert_ne!(
            by_wall & reach_bit(0, 0, 0),
            0,
            "a probe always reaches itself"
        );
        assert_eq!(
            by_wall & reach_bit(0, -1, 0),
            0,
            "below the lattice is no probe"
        );
        let beyond = mask(4, 0, 0);
        assert_eq!(
            beyond & reach_bit(-1, 0, 0),
            0,
            "and the wall is as opaque from the far side"
        );

        let corner = mask(0, 0, 0);
        for (dx, dy, dz) in itertools3().map(|(a, b, c)| (a as i32 - 1, b as i32 - 1, c as i32 - 1))
        {
            let in_lattice = dx >= 0 && dy >= 0 && dz >= 0;
            assert_eq!(
                corner & reach_bit(dx, dy, dz) != 0,
                in_lattice,
                "corner probe, neighbour ({dx}, {dy}, {dz}): free cells all the way, so exactly the \
                 octant that lies in the lattice"
            );
        }

        // Probe (6, 2, 2) is cell (12, 4, 4): five solid cells deep on every axis.
        assert_eq!(
            mask(6, 2, 2),
            reach_bit(0, 0, 0),
            "a buried probe averages only itself"
        );
        assert_eq!(
            mask(5, 2, 2) & reach_bit(1, 0, 0),
            0,
            "a neighbour of a buried probe must not average it in"
        );
    }

    /// The CPU twin of `probe_reachable`: the sample count, shared by both walks.
    fn reach_samples(p: Vec3, q: Vec3) -> u32 {
        ((2.0 * (q - p).length()).ceil() as u32).max(1)
    }

    /// The most samples `probe_reachable` may take over a grid of `extent` cells.
    fn reach_step_limit(extent: [u32; 3]) -> u32 {
        2 * (extent[0] + extent[1] + extent[2]) + 16
    }

    fn occupied_at(p: Vec3, grid: &WorldVoxelGrid) -> bool {
        let c = p.floor().to_array();
        let e = grid.extent;
        if (0..3).any(|a| !(c[a] >= 0.0 && c[a] < e[a] as f32)) {
            return false;
        }
        let flat = c[0] as u32 + e[0] * (c[1] as u32 + e[1] * c[2] as u32);
        grid.occupancy[flat as usize]
    }

    /// The answer and the samples taken by the walk over every sample of `p..q`: the reference the
    /// bounded walk must agree with. It takes `reach_samples` steps, so call it on short lines only.
    fn walk_every_sample(p: Vec3, q: Vec3, grid: &WorldVoxelGrid) -> (bool, u32) {
        let samples = reach_samples(p, q);
        for j in 0..samples {
            let t = (j as f32 + 0.5) / samples as f32;
            if occupied_at(p * (1.0 - t) + q * t, grid) {
                return (false, j + 1);
            }
        }
        (true, samples)
    }

    /// The answer and the samples taken by the shader's walk.
    fn walk_bounded(p: Vec3, q: Vec3, grid: &WorldVoxelGrid) -> (bool, u32) {
        let samples = reach_samples(p, q);
        let lo = Vec3::splat(-0.5);
        let hi = Vec3::from_array(std::array::from_fn(|a| grid.extent[a] as f32 + 0.5));
        let d = q - p;
        let (mut near, mut far) = (0.0f32, 1.0f32);
        for a in 0..3 {
            if d[a] == 0.0 {
                if p[a] < lo[a] || p[a] > hi[a] {
                    return (true, 0);
                }
            } else {
                let (t0, t1) = ((lo[a] - p[a]) / d[a], (hi[a] - p[a]) / d[a]);
                near = near.max(t0.min(t1));
                far = far.min(t0.max(t1));
            }
        }
        if far < near {
            return (true, 0);
        }
        let n = samples as f32;
        let first = ((near * n - 0.5).ceil() - 1.0).clamp(0.0, n) as u32;
        let end = samples.min(((far * n - 0.5).floor() + 2.0).clamp(0.0, n) as u32);
        let mut steps = 0;
        for k in 0..reach_step_limit(grid.extent) {
            let j = first.saturating_add(k);
            if j >= end {
                break;
            }
            steps = k + 1;
            let t = (j as f32 + 0.5) / samples as f32;
            if occupied_at(p * (1.0 - t) + q * t, grid) {
                return (false, steps);
            }
        }
        (true, steps)
    }

    fn neighbour_offsets() -> impl Iterator<Item = Vec3> {
        itertools3().map(|(x, y, z)| Vec3::new(x as f32, y as f32, z as f32) - Vec3::ONE)
    }

    /// A probe spacing of any size leaves the walk within its step limit, on an empty grid where
    /// nothing ends it early.
    #[test]
    fn the_reach_walk_takes_a_bounded_number_of_steps_at_any_spacing() {
        let grid = grid_of([16, 12, 16], |_, _, _| None);
        let limit = reach_step_limit(grid.extent);
        for ratio in [1.0, 2.0, 7.5, 2048.0, 1e10, 1e19, f32::INFINITY] {
            for p in [Vec3::ZERO, Vec3::new(8.0, 6.0, 8.0), Vec3::splat(-ratio)] {
                for offset in neighbour_offsets() {
                    // An axis the neighbour does not move on keeps `p`'s value: `0 * inf` is NaN.
                    let q = Vec3::from_array(std::array::from_fn(|a| {
                        if offset[a] == 0.0 {
                            p[a]
                        } else {
                            p[a] + offset[a] * ratio
                        }
                    }));
                    let (_, steps) = walk_bounded(p, q, &grid);
                    assert!(
                        steps <= limit,
                        "ratio {ratio}: {p} to {q} takes {steps} > {limit}"
                    );
                }
            }
        }
        let nan = Vec3::splat(f32::NAN);
        assert!(walk_bounded(nan, nan, &grid).1 <= limit);
    }

    /// The bounded walk gives the same answer as the walk over every sample, on the spacings
    /// scenes use (1 to 3 cells) at every `gi_probe_scale`, for points inside, outside and across
    /// random grids, and for every line between points on a grid's faces, edges and corners.
    #[test]
    fn the_bounded_reach_walk_answers_as_the_full_walk_does() {
        let mut rng = ludion_core::rng::DeterministicRng::new(1);
        let mut answers = [0u32; 2];
        let mut check = |p: Vec3, q: Vec3, grid: &WorldVoxelGrid| -> bool {
            let full = walk_every_sample(p, q, grid).0;
            let (bounded, steps) = walk_bounded(p, q, grid);
            assert_eq!(bounded, full, "{p} to {q} in {:?}", grid.extent);
            assert!(steps <= reach_step_limit(grid.extent));
            answers[usize::from(full)] += 1;
            full
        };

        let scales = [1.0, 1.5, 2.0, 4.0];
        for _ in 0..200 {
            let extent: [u32; 3] = std::array::from_fn(|_| rng.gen_range_u32(1..25));
            let density = [0.02, 0.1, 0.4][rng.gen_range_usize(0..3)];
            let cells: Vec<bool> = (0..extent[0] * extent[1] * extent[2])
                .map(|_| rng.next_f32() < density)
                .collect();
            let grid = grid_of(extent, |x, y, z| {
                cells[(x + extent[0] * (y + extent[1] * z)) as usize].then_some(0.0)
            });
            for _ in 0..100 {
                let spacing = [1.0, 2.0, 3.0, 1.0 + 2.0 * rng.next_f32()]
                    [rng.gen_range_usize(0..4)]
                    * scales[rng.gen_range_usize(0..scales.len())];
                let anywhere = |rng: &mut ludion_core::rng::DeterministicRng| {
                    Vec3::from_array(std::array::from_fn(|a| {
                        rng.next_f32() * (extent[a] as f32 + 8.0) - 4.0
                    }))
                };
                // A lattice probe, up to the closing one past the far face.
                let lattice = Vec3::from_array(std::array::from_fn(|a| {
                    let count = (extent[a] as f32 / spacing).ceil().max(1.0) as u32 + 1;
                    rng.gen_range_u32(0..count) as f32 * spacing
                }));
                // Where a pushed-out probe starts its march.
                let centre = anywhere(&mut rng).floor() + 0.5;
                let p = [lattice, centre, anywhere(&mut rng)][rng.gen_range_usize(0..3)];
                let offset = Vec3::from_array(std::array::from_fn(|_| {
                    rng.gen_range_u32(0..3) as f32 - 1.0
                }));
                let q = [p + offset * spacing, anywhere(&mut rng)][rng.gen_range_usize(0..2)];
                check(p, q, &grid);
            }
        }

        let extent = [4u32, 3, 5];
        let points: Vec<Vec3> = {
            let along = |a: usize| {
                let e = extent[a] as f32;
                [-2.0, 0.0, 1.5, e, e + 2.0]
            };
            let mut points = Vec::new();
            for x in along(0) {
                for y in along(1) {
                    for z in along(2) {
                        points.push(Vec3::new(x, y, z));
                    }
                }
            }
            points
        };
        let grids = [
            grid_of(extent, |_, _, _| Some(0.0)),
            grid_of(extent, |x, y, z| {
                (x == 0 || y == 0 || z == 0).then_some(0.0)
            }),
            grid_of(extent, |x, y, z| {
                (x + 1 == extent[0] || y + 1 == extent[1] || z + 1 == extent[2]).then_some(0.0)
            }),
        ];
        for grid in &grids {
            for &p in &points {
                for &q in &points {
                    check(p, q, grid);
                }
            }
        }
        // Lines of 2048 cells, and of the 8192 that the largest `gi_probe_scale` makes of it,
        // through a grid with half a wall across X: starting inside, on a face and outside.
        let grid = grid_of([16, 12, 16], |x, y, _| (x == 8 && y < 6).then_some(0.0));
        let mut long = [0u32; 2];
        for length in [2048.0, 8192.0] {
            for direction in [
                Vec3::X,
                Vec3::NEG_Y,
                Vec3::Z,
                Vec3::new(1.0, 0.0, 1.0),
                Vec3::new(-1.0, 1.0, 1.0),
            ] {
                let reach = direction * length;
                let mut lines: Vec<(Vec3, Vec3)> = [
                    Vec3::new(3.5, 2.5, 8.5),
                    Vec3::new(3.5, 9.5, 8.5),
                    Vec3::new(0.0, 2.5, 8.5),
                ]
                .map(|p| (p, p + reach))
                .to_vec();
                // Both ends outside, passing through the grid midway, at the wall's height and over it.
                lines.extend(
                    [Vec3::new(12.0, 2.5, 8.5), Vec3::new(12.0, 9.5, 8.5)]
                        .map(|middle| (middle - reach * 0.5, middle + reach * 0.5)),
                );
                for (p, q) in lines {
                    long[usize::from(check(p, q, &grid))] += 1;
                }
            }
        }
        assert!(
            long[0] > 0 && long[1] > 0,
            "long lines must answer both ways: {long:?}"
        );
        assert!(
            answers[0] > 5_000 && answers[1] > 5_000,
            "both answers must be well represented: {answers:?}"
        );
    }

    /// The lines of `probe_reachable` the twin states, missing from `source`.
    fn missing_reach_lines(source: &str) -> Vec<&'static str> {
        let start = source
            .find("fn probe_reachable(")
            .expect("the shader defines it");
        let len = source[start..].find("\n}\n").expect("the function ends");
        let body = &source[start..start + len];
        [
            "let samples = max(1u, u32(ceil(2.0 * length(q - p))));",
            "let lo = vec3<f32>(-0.5);",
            "let hi = vec3<f32>(extent) + 0.5;",
            "let d = q - p;",
            "let still = d == vec3<f32>(0.0);",
            "if (any(still & ((p < lo) | (p > hi)))) {\n        return true;\n    }",
            "let divisor = select(d, vec3<f32>(1.0), still);",
            "let a = (lo - p) / divisor;",
            "let b = (hi - p) / divisor;",
            "let t0 = select(min(a, b), vec3<f32>(0.0), still);",
            "let t1 = select(max(a, b), vec3<f32>(1.0), still);",
            "let near = max(max(max(t0.x, t0.y), t0.z), 0.0);",
            "let far = min(min(min(t1.x, t1.y), t1.z), 1.0);",
            "if (far < near) {\n        return true;\n    }",
            "let n = f32(samples);",
            "let first = u32(clamp(ceil(near * n - 0.5) - 1.0, 0.0, n));",
            "let end = min(samples, u32(clamp(floor(far * n - 0.5) + 2.0, 0.0, n)));",
            "let limit = u32(2 * (extent.x + extent.y + extent.z) + 16);",
            "for (var k = 0u; k < limit; k = k + 1u) {",
            "let j = first + k;",
            "if (j >= end) {\n            break;\n        }",
            "let t = (f32(j) + 0.5) / f32(samples);",
            "occupied_at(mix(p, q, t), extent)",
        ]
        .into_iter()
        .filter(|line| !body.contains(line))
        .collect()
    }

    /// The shader keeps the sample rule, the span and the step limit the twin states.
    #[test]
    fn the_shader_bounds_the_reach_walk() {
        let missing = missing_reach_lines(include_str!("shaders/gi_bake.wgsl"));
        assert!(missing.is_empty(), "`probe_reachable` lost {missing:?}");
    }

    const ISOLATION_LIMIT: f32 = 8.0;
    const DARK_LIMIT: f32 = 0.075;

    /// **Test-only.** Copies a storage buffer of `len` `u32`s back to the CPU. Blocking, like
    /// [`read_probes`]; the hit cache is asserted this way and used no other way on the CPU.
    fn read_buffer_u32(gpu: &Gpu, buffer: &wgpu::Buffer, len: usize) -> Vec<u32> {
        let bytes = (len * std::mem::size_of::<u32>()) as u64;
        let device = gpu.device();
        let staging = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("gi hit cache readback"),
            size: bytes,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("gi hit cache readback"),
        });
        encoder.copy_buffer_to_buffer(buffer, 0, &staging, 0, bytes);
        gpu.queue().submit(Some(encoder.finish()));

        let (tx, rx) = std::sync::mpsc::channel();
        staging.slice(..).map_async(wgpu::MapMode::Read, move |r| {
            let _ = tx.send(r);
        });
        device
            .poll(wgpu::PollType::wait_indefinitely())
            .expect("device poll succeeds");
        rx.recv().expect("map completes").expect("map succeeds");

        let mapped = staging.slice(..).get_mapped_range().expect("mapped range");
        let out = bytemuck::cast_slice::<u8, u32>(&mapped).to_vec();
        drop(mapped);
        staging.unmap();
        out
    }

    /// `gi_bake.wgsl` and `gi_inject.wgsl` cannot compose `snippets/lights.wgsl` (it declares
    /// group 1 bindings), so each keeps a copy of the cone pair; this pins both copies to the
    /// snippet byte for byte.
    #[test]
    fn the_gi_shaders_carry_the_lights_snippets_spot_cone_verbatim() {
        let snippet = include_str!("shaders/snippets/lights.wgsl");
        let shaders = [
            ("gi_bake.wgsl", include_str!("shaders/gi_bake.wgsl")),
            ("gi_inject.wgsl", include_str!("shaders/gi_inject.wgsl")),
        ];
        for name in ["fn spot_cone(", "fn spot_factor("] {
            let start = snippet
                .find(name)
                .expect("the snippet defines the function");
            let len = snippet[start..].find("\n}\n").expect("the function ends") + 3;
            let body = &snippet[start..start + len];
            for (file, source) in shaders {
                assert!(
                    source.contains(body),
                    "{file}'s `{name}` no longer matches snippets/lights.wgsl's verbatim; the copy \
                     exists because {file} cannot compose lights.wgsl, so edit both together"
                );
            }
        }
    }

    /// A marked spot is injected, not baked: through [`static_spots`], wherever it sits, aims or
    /// opens, the cache key is the key of the same set without it, and unmarking it re-keys the bake.
    #[test]
    fn a_marked_spot_never_reaches_the_lights_signature() {
        let points = [point_light(Vec3::new(1.0, 2.0, 3.0), Vec3::ONE, 2.0, 6.0)];
        let mut spot = spot_light(
            Vec3::new(0.0, 4.0, 0.0),
            Vec3::NEG_Y,
            Vec3::ONE,
            8.0,
            15.0,
            30.0,
        );
        spot.dynamic = true;
        let no_spot = lights_signature(&points, &[], None);
        assert_eq!(
            lights_signature(
                &points,
                &static_spots(&[spot], &GiLightPoses::default()),
                None
            ),
            no_spot
        );
        for edit in [
            |s: &mut SpotLightData| s.position.x += 1.0,
            |s: &mut SpotLightData| s.direction = Vec3::X,
            |s: &mut SpotLightData| s.cos_outer = 0.5,
            |s: &mut SpotLightData| s.cos_inner = 0.95,
        ] {
            let mut moved = spot;
            edit(&mut moved);
            assert_eq!(
                lights_signature(
                    &points,
                    &static_spots(&[moved], &GiLightPoses::default()),
                    None
                ),
                no_spot,
                "a marked spot's motion must not re-key the bake"
            );
        }
        let unmarked = SpotLightData {
            dynamic: false,
            ..spot
        };
        assert_ne!(
            lights_signature(
                &points,
                &static_spots(&[unmarked], &GiLightPoses::default()),
                None
            ),
            no_spot,
            "unmarking the spot puts it in the bake and its key"
        );
    }

    /// The cache key reads every spot field the bake reads — aim, place, both cone cosines — and a
    /// spot-free set hashes exactly as before spots joined the key.
    #[test]
    fn the_lights_signature_reads_a_spots_aim_cone_and_place() {
        let points = [point_light(Vec3::new(1.0, 2.0, 3.0), Vec3::ONE, 2.0, 6.0)];
        let spot = spot_light(
            Vec3::new(0.0, 4.0, 0.0),
            Vec3::NEG_Y,
            Vec3::ONE,
            8.0,
            15.0,
            30.0,
        );
        let base = lights_signature(&points, &[spot], None);

        assert_eq!(
            base,
            lights_signature(&points, &[spot], None),
            "an unchanged spot keeps its key"
        );
        let changed = |edit: fn(&mut SpotLightData), what: &str| {
            let mut moved = spot;
            edit(&mut moved);
            assert_ne!(
                base,
                lights_signature(&points, &[moved], None),
                "a spot whose {what} changed must re-key the bake"
            );
        };
        changed(|s| s.direction = Vec3::X, "aim");
        changed(|s| s.position.x += 1.0, "position");
        changed(|s| s.cos_outer = 0.5, "outer cone");
        changed(|s| s.cos_inner = 0.95, "inner cone");

        let point_only = lights_signature(&points, &[], None);
        assert_ne!(base, point_only, "adding a spot must re-key the bake");
        assert_eq!(
            point_only,
            lights_signature(&points, &[], None),
            "a point-only key is stable"
        );
    }
}
