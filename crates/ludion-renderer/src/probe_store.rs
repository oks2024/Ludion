//! The probe store: a content key for a probe's prefiltered cube, the KTX2 entry it is kept in, and
//! the slot readback and upload around it (`Plan/reflections.md` decisions 19 and 22).
//!
//! The key hashes exactly what `probe_capture`'s capture reads: the derived face scene (so a sprite,
//! the sun disc, the camera or the composite's `post` never moves it), the quality toggles and
//! parameters, the renderer's shader code key, the face size and [`PROBE_BAKE_VERSION`], plus the
//! probe's capture point. The key is order-free: meshes, assets, bone palettes and lights are hashed
//! as content records, so entity slots and spawn history never reach it. Shape, blend and priority shade the probe; they are not captured, so they
//! are not in the key.
//!
//! The adapter is not a key term, deliberately: `ludion export` bakes on the dev machine's GPU and
//! ships the entries, and the device looks them up by key, so an adapter term would make every
//! shipped entry miss. The bytes differ across adapters only perceptually, and `--probes rebake` is
//! the escape.

use std::fmt::Debug;
use std::fs::File;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use ludion_assets::content_hash;
use ludion_assets::cooked::{ProbeCube, cooked_file_name, read_probe_cube, write_probe_cube};
use ludion_core::diagnostics::Diagnostic;
use ludion_core::math::glam::{Mat4, Vec3};
use ludion_render_graph::Gpu;

use crate::air::Air;
use crate::gi_bake::{lights_signature, static_lights, static_spots};
use crate::probe_capture::{capture_world, face_scene};
use crate::quality::{Quality, QualityParams};
use crate::scene::{MeshData, MeshInstance, MeshShape, MeshTexture, RenderScene, SkyMode};

/// Bump whenever the capture or the prefilter produces different bytes for the same input; every
/// stored entry is then orphaned. `ludion-engine`'s `probe_bake_pin` test fails when the capture
/// moves without this changing: bump it when that pin moves, then re-bless the pin. 4: the capture
/// holds geometry only (sky rgb 0) and the entry carries the baked irradiance the live relight
/// divides by. 5: an emissive layer the relight leaves unscaled. 6: the baked irradiance is per
/// axis. 7: the pin's fixture gained one dominant term per face; capture code is unchanged. 8: an
/// unmarked `SpotLight` bakes into the GI bounce, so the pin fixture's spot reaches its captures.
/// 9: the GI bake rotates its ray set per probe and filters its volumes; the injection carries an
/// L1 term.
///
/// A change that moves only atmosphere captures bumps the atmosphere's tag in [`world_key`] instead,
/// so that no other stored entry and no pin moves: the tag is 3 since their direct sunlight is
/// captured apart.
pub const PROBE_BAKE_VERSION: u32 = 9;

const TEXEL_BYTES: u32 = 8;

/// What the key writer feeds the hasher: fixed-width little-endian numbers, length-prefixed strings.
struct KeyWriter(Vec<u8>);

impl KeyWriter {
    fn u32(&mut self, v: u32) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }

    fn u64(&mut self, v: u64) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }

    fn f32(&mut self, v: f32) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }

    fn str(&mut self, s: &str) {
        self.u64(s.len() as u64);
        self.0.extend_from_slice(s.as_bytes());
    }

    /// A value through `Debug`: every field is included, so a new one enters the key unasked, and
    /// `f32` prints shortest round-trip, which is deterministic. `-0.0` prints differently from
    /// `0.0`; the cost is a spurious miss and one recapture, so it is not normalised.
    fn debug(&mut self, v: &impl Debug) {
        self.str(&format!("{v:?}"));
    }

    fn map(&mut self, map: Option<&MeshTexture>) {
        match map {
            Some(map) => {
                self.u32(1);
                self.u64(map.image.identity());
                self.debug(&map.wrap);
            }
            None => self.u32(0),
        }
    }
}

/// The key of everything a probe capture of `face_scene` reads except the capture point.
///
/// `face_scene` is the derived scene (`probe_capture::face_scene`), never the raw one, so what the
/// capture strips cannot move the key. The destructure below names every `RenderScene` field with
/// no `..`: a new field is a compile error until it is hashed or its exclusion is argued.
///
/// The key is order-free: instances, mesh assets, bone palettes and lights are hashed as content
/// records and sorted, so entity slots, spawn history and the static prefix never reach it. The
/// voxel grid still enters by `hash`, which depends on slot order while the voxelizer's combine is
/// last-writer-wins.
///
/// Small `Copy` structs are hashed through `Debug`; heavy data (meshes, maps, the voxel grid)
/// through its content key.
pub(crate) fn world_key(
    face_scene: &RenderScene,
    quality: &Quality,
    params: &QualityParams,
    code: u64,
    face: u32,
) -> u64 {
    let RenderScene {
        // keys are made origin-independent separately
        origin: _,
        // per face; the capture point enters through `probe_key`
        camera: _,
        // a debug-only frustum for the camera cull view; probe capture prepares no cull and draws
        // through its own face cameras, so it must never move a key (as `camera` above)
        cull_camera: _,
        // probe capture runs no cull, so every mesh draws level 0 whatever the knobs say
        lod: _,
        ambient,
        // set on a derived view only; a capture is the main frame's world, drawn lit under the sky
        background: _,
        unlit: _,
        // only sprites, particles, text and the UI index it, and the face scene has none
        textures: _,
        mesh_assets,
        // never drawn, so never captured
        prewarm: _,
        // its key is entity-ordered; the instances are hashed per record and a static draws as a
        // dynamic does in a capture
        statics: _,
        meshes,
        // the lists below are stripped from the face scene
        sprites: _,
        ground_markers: _,
        ground_marker_profiles: _,
        silhouettes: _,
        motion: _,
        blended: _,
        drop_shadows: _,
        decals: _,
        surface_ribbons: _,
        debug_lines: _,
        debug_view: _,
        particles: _,
        trails: _,
        texts: _,
        ui: _,
        probes: _,
        // the capture reads the frozen world, never a nested one
        probe_world: _,
        lights,
        spot_lights,
        sun,
        environment,
        // the capture graph has no composite, and the face scene zeroes the strengths that gate the
        // screen-space chains, so no pass of it reads `post`
        post: _,
        // the LUT is a composite-only step, like `post`
        lut: _,
        voxel,
        // keyed by its content hash and parameters, and only when there is a ground
        terrain,
        gi,
        // the light lists are hashed above; these are where the GI bake reads them
        gi_lights: _,
        // keyed through the instances that read it, by value rather than by offset
        bone_palette,
        // CPU-only lens data, always `None` here: `face_scene` drops the gun and its lens
        viewmodel: _,
        // `face_scene` clears the secondary views: a capture draws one world, never a nested view
        views: _,
        // `face_scene` drops the rain: a probe capture draws the world without weather.
        rain: _,
        // `face_scene` drops the clouds: a probe captures the bare sky.
        clouds: _,
        // `face_scene` drops the far field: a probe captures no stars, nebula or sky bodies.
        stars: _,
        nebula: _,
        sky_bodies: _,
        // a capture draws and is lit by the atmosphere at its frozen sun
        sky,
        // layers filter the main frame and the views; a capture draws the scene it is given
        layered: _,
        // `face_scene` drops the screen effects: they filter the displayed frame, never a capture
        screen_effects: _,
    } = face_scene;

    let mut w = KeyWriter(Vec::new());
    w.u32(PROBE_BAKE_VERSION);
    w.u32(face);
    w.u64(code);
    // The seven toggles as `Debug` prints them, so a toggle that moves only atmosphere captures
    // is keyed in their arm below and moves no other key.
    let Quality {
        ssao,
        shafts,
        dof,
        gi_dynamic,
        shadows,
        ssr,
        cloud_slab,
        atmosphere,
    } = *quality;
    w.str(&format!(
        "Quality {{ ssao: {ssao}, shafts: {shafts}, dof: {dof}, gi_dynamic: {gi_dynamic}, \
         shadows: {shadows}, ssr: {ssr}, cloud_slab: {cloud_slab} }}"
    ));
    w.debug(params);
    w.debug(ambient);
    let mut instances: Vec<u64> = meshes
        .iter()
        .map(|instance| instance_hash(instance, mesh_assets, bone_palette))
        .collect();
    instances.sort_unstable();
    w.u64(instances.len() as u64);
    for hash in instances {
        w.u64(hash);
    }
    sorted_debug(&mut w, lights);
    sorted_debug(&mut w, spot_lights);
    w.debug(sun);
    w.debug(environment);
    // Nothing for the gradient, so its keys do not move.
    if let SkyMode::Atmosphere { sun } = sky {
        w.u32(3);
        w.debug(sun);
        w.debug(&Air::EARTH);
        // The capture is under the computed gradient.
        if !atmosphere {
            w.u32(4);
        }
    }
    match voxel {
        Some(grid) => {
            w.u32(1);
            w.u64(grid.hash);
        }
        None => w.u32(0),
    }
    w.debug(gi);
    // Nothing for a scene without ground, so its key does not move. Never `debug`: it would print
    // every height.
    if let Some(terrain) = terrain {
        w.u32(1);
        w.u64(terrain.content_hash());
        for side in terrain.size() {
            w.u32(side);
        }
        w.f32(terrain.spacing());
        for v in terrain.origin().to_array() {
            w.f32(v);
        }
        w.u32(terrain.layers().len() as u32);
        for layer in terrain.layers() {
            let [r, g, b] = layer.base_color;
            for v in [r, g, b, layer.roughness, layer.metallic, layer.porosity] {
                w.f32(v);
            }
        }
        w.u64(terrain.weights_hash());
        w.u64(terrain.maps_hash());
        for maps in terrain.layer_maps() {
            w.f32(maps.tiling);
            w.u32(u32::from(
                maps.projection == crate::TerrainProjection::Triplanar,
            ));
            w.f32(maps.normal_scale);
            w.f32(maps.occlusion_strength);
        }
        w.u32(u32::from(terrain.cast_shadows()));
        // Nothing without a ring, so ring-less keys do not move.
        if let Some(far) = terrain.far() {
            w.u64(far.content_hash());
            for side in far.size() {
                w.u32(side);
            }
            w.f32(far.spacing());
            w.u64(far.weights_hash());
        }
    }
    content_hash(&w.0)
}

/// One mesh asset's content: its hash and, when it has maps, every map's identity and the scales.
fn asset_bytes(w: &mut KeyWriter, asset: &MeshData) {
    w.u64(asset.hash);
    match &asset.textures {
        Some(textures) => {
            w.u32(1);
            for map in [
                &textures.base_color,
                &textures.metallic_roughness,
                &textures.normal,
                &textures.occlusion,
                &textures.emissive,
            ] {
                w.map(map.as_ref());
            }
            w.f32(textures.normal_scale);
            w.f32(textures.occlusion_strength);
        }
        None => w.u32(0),
    }
}

/// A mesh instance's content hash: its asset by content (never its table index) and its bone
/// palette slice by value (never its offset), so no slot or table order reaches it.
fn instance_hash(instance: &MeshInstance, assets: &[Arc<MeshData>], palette: &[Mat4]) -> u64 {
    // Full destructure: a new `MeshInstance` field fails to compile here until it is keyed.
    let MeshInstance {
        shape,
        model,
        normal_matrix,
        color,
        material,
        use_vertex_material,
        fade,
        fade_height_min,
        flash,
        flash_color,
        wrap,
        scatter_color,
        bone_offset,
        cast_shadows,
        // Probe captures carry no rain, so the rain map's occluder flag cannot change a capture.
        rain_occluder: _,
        viewmodel,
        rim,
        medium,
        // Probe captures carry no rain, so porosity cannot change a capture.
        porosity: _,
        // Probe captures draw no clear coat: a probe's eye is not the player's.
        coat: _,
    } = instance;
    let mut w = KeyWriter(Vec::new());
    let mut skin_joints = 0;
    match shape {
        MeshShape::Cube => w.u32(0),
        MeshShape::Plane => w.u32(1),
        MeshShape::Sphere => w.u32(2),
        MeshShape::Asset(index) => match assets.get(*index) {
            Some(asset) => {
                w.u32(3);
                asset_bytes(&mut w, asset);
                skin_joints = asset.skin_joints.len();
            }
            None => w.u32(4),
        },
    }
    // offset 0 is unskinned; otherwise the instance reads `palette[offset - 1..][..joints]`
    match bone_offset.checked_sub(1) {
        None => w.u32(0),
        Some(start) => {
            w.u32(1);
            let start = (start as usize).min(palette.len());
            let end = (start + skin_joints).min(palette.len());
            w.u64((end - start) as u64);
            for matrix in &palette[start..end] {
                for v in matrix.to_cols_array() {
                    w.f32(v);
                }
            }
        }
    }
    let floats = model
        .to_cols_array()
        .into_iter()
        .chain(normal_matrix.to_cols_array())
        .chain(color.iter().copied())
        .chain(material.iter().copied())
        .chain([*fade, *fade_height_min, *flash, *wrap, *medium])
        .chain(flash_color.iter().copied())
        .chain(scatter_color.iter().copied())
        .chain(rim.iter().copied());
    for v in floats {
        w.f32(v);
    }
    w.0.extend_from_slice(&[
        u8::from(*use_vertex_material),
        u8::from(*cast_shadows),
        u8::from(*viewmodel),
    ]);
    content_hash(&w.0)
}

/// A list hashed without its order: each item through `Debug`, sorted, count first. Duplicates stay.
fn sorted_debug<T: Debug>(w: &mut KeyWriter, items: &[T]) {
    let mut strings: Vec<String> = items.iter().map(|item| format!("{item:?}")).collect();
    strings.sort_unstable();
    w.u64(strings.len() as u64);
    for s in &strings {
        w.str(s);
    }
}

/// A probe's store key: the world key and its capture point. The capture is world-axis-aligned, so
/// the rotation is not an input.
pub(crate) fn probe_key(world: u64, position: Vec3) -> u64 {
    let mut bytes = Vec::with_capacity(20);
    bytes.extend_from_slice(&world.to_le_bytes());
    for c in position.to_array() {
        bytes.extend_from_slice(&c.to_le_bytes());
    }
    content_hash(&bytes)
}

/// The keys of what `scene` bakes, at a fixed quality, code key and face size: the GI bake's light
/// signature as the frame and as a probe face ask for it, the capture world's key and each probe's
/// store key. For `ludion-engine`'s tests, which pin them.
#[doc(hidden)]
pub fn bake_keys(scene: &RenderScene) -> ([u64; 2], u64, Vec<u64>) {
    let lights = |scene: &RenderScene| {
        lights_signature(
            &static_lights(&scene.lights, &scene.gi_lights.points),
            &static_spots(&scene.spot_lights, &scene.gi_lights),
            scene.sun.as_ref(),
        )
    };
    let face = face_scene(capture_world(scene), Vec3::ZERO, 0);
    let world = world_key(&face, &Quality::FULL, &QualityParams::MEDIUM, 0, 64);
    let probes = scene
        .probes
        .iter()
        .map(|probe| probe_key(world, probe.world_position))
        .collect();
    ([lights(scene), lights(&face)], world, probes)
}

/// The entry path of `key` under `dir`.
pub(crate) fn entry_path(dir: &Path, key: u64) -> PathBuf {
    dir.join(cooked_file_name(key))
}

/// The stored cube for `key`, or `None` for a missing, unreadable or invalid entry (a miss).
pub(crate) fn read_entry(dir: &Path, key: u64, face: u32, level_count: u32) -> Option<ProbeCube> {
    let bytes = std::fs::read(entry_path(dir, key)).ok()?;
    read_probe_cube(&bytes, face, level_count).ok()
}

/// Writes the entry atomically (a temp file, then a rename). A failure is dropped: the store is a
/// cache and the slot is already correct.
pub(crate) fn write_entry(dir: &Path, key: u64, face: u32, cube: &ProbeCube) {
    let path = entry_path(dir, key);
    let temp = path.with_extension(format!("{}.tmp", std::process::id()));
    let write = || -> std::io::Result<()> {
        std::fs::create_dir_all(dir)?;
        ludion_core::atomic::create_temp(&temp)?.write_all(&write_probe_cube(face, cube))?;
        std::fs::rename(&temp, &path)
    };
    if write().is_err() {
        let _ = std::fs::remove_file(&temp);
    }
}

/// Stamps `paths` as used now, on a short-lived named thread: a store hit lands on the sim thread
/// inside a frame, which reads no clock and waits on no stamp I/O. Best-effort and silent: a failed
/// spawn, a read-only store or a process that exits first only loses a stamp, which means an earlier
/// eviction and one recapture.
pub(crate) fn stamp_used(paths: Vec<PathBuf>) -> Option<std::thread::JoinHandle<()>> {
    std::thread::Builder::new()
        .name("probe-store-stamp".to_owned())
        .spawn(move || {
            // The clock is read here and nowhere else: the stamp is a cache-eviction hint and no
            // time reaches a pixel, the sim or a frame.
            #[allow(clippy::disallowed_methods)]
            let now = SystemTime::now();
            for path in paths {
                let _ = File::options()
                    .write(true)
                    .open(&path)
                    .and_then(|file| file.set_modified(now));
            }
        })
        .ok()
}

/// What [`prune_store`] removed and what the store holds afterwards.
#[derive(Debug, Default, PartialEq, Eq, Clone, Copy)]
pub struct ProbePrune {
    /// Entries removed.
    pub entries: usize,
    /// Dead temp files removed.
    pub temps: usize,
    /// Bytes those removals freed.
    pub bytes: u64,
    /// Bytes the store's entries and temps hold after the prune.
    pub store_bytes: u64,
    /// The store still exceeds the cap: everything left was used recently or belongs to this warm.
    pub over_cap: bool,
}

struct Limits {
    unused_ttl: Duration,
    recent_floor: Duration,
    cap: u64,
    temp_ttl: Duration,
}

impl Limits {
    const DEFAULT: Limits = Limits {
        unused_ttl: UNUSED_TTL,
        recent_floor: RECENT_FLOOR,
        cap: STORE_CAP,
        temp_ttl: TEMP_TTL,
    };
}

/// An entry unused this long is removed.
const UNUSED_TTL: Duration = Duration::from_secs(14 * 24 * 3600);
/// The store's size cap; the oldest entries go first once it is exceeded.
const STORE_CAP: u64 = 4 << 30;
/// An entry used within this window is never removed to meet the cap.
const RECENT_FLOOR: Duration = Duration::from_secs(24 * 3600);
/// A temp file older than this is the debris of a dead writer.
const TEMP_TTL: Duration = Duration::from_secs(3600);

/// Bounds the store at `dir` by last-used age (an entry's mtime: a write sets it, a store hit
/// refreshes it): entries unused past `UNUSED_TTL` go, then the oldest until the store fits
/// `STORE_CAP`, never one used within `RECENT_FLOOR`. An entry whose key is in `keep` (what the
/// caller just resolved) is never removed. A temp older than `TEMP_TTL` goes; a live writer's is
/// fresh. Any other name is left alone. A cache: failures are dropped.
pub fn prune_store(dir: &Path, keep: &[u64], now: SystemTime) -> ProbePrune {
    prune_with(dir, keep, now, &Limits::DEFAULT)
}

struct Held {
    path: PathBuf,
    name: String,
    key: u64,
    size: u64,
    age: Duration,
}

fn prune_with(dir: &Path, keep: &[u64], now: SystemTime, limits: &Limits) -> ProbePrune {
    let mut report = ProbePrune::default();
    let Ok(read) = std::fs::read_dir(dir) else {
        return report;
    };
    let mut entries: Vec<Held> = Vec::new();
    for item in read.flatten() {
        let Ok(meta) = item.metadata() else { continue };
        if !meta.is_file() {
            continue;
        }
        let name = item.file_name().to_string_lossy().into_owned();
        let size = meta.len();
        let Ok(modified) = meta.modified() else {
            report.store_bytes += size;
            continue;
        };
        // A future mtime (a clock step) reads as just used.
        let age = now.duration_since(modified).unwrap_or(Duration::ZERO);
        if is_temp_name(&name) {
            if age > limits.temp_ttl && std::fs::remove_file(item.path()).is_ok() {
                report.temps += 1;
                report.bytes += size;
            } else {
                report.store_bytes += size;
            }
        } else if let Some(key) = entry_key(&name) {
            entries.push(Held {
                path: item.path(),
                name,
                key,
                size,
                age,
            });
        }
    }
    let removable = |held: &Held| !keep.contains(&held.key);
    let mut survivors = Vec::new();
    for held in entries {
        if held.age > limits.unused_ttl
            && removable(&held)
            && std::fs::remove_file(&held.path).is_ok()
        {
            report.entries += 1;
            report.bytes += held.size;
        } else {
            survivors.push(held);
        }
    }
    evict_over_cap(&mut survivors, &mut report, limits, removable);
    report.store_bytes += survivors.iter().map(|held| held.size).sum::<u64>();
    report.over_cap = report.store_bytes > limits.cap;
    report
}

/// Removes the oldest of `held` that are removable and not recent until the store fits the cap, or
/// nothing eligible is left. `report.store_bytes` carries the temps' bytes on entry.
fn evict_over_cap(
    held: &mut Vec<Held>,
    report: &mut ProbePrune,
    limits: &Limits,
    removable: impl Fn(&Held) -> bool,
) {
    let mut total = report.store_bytes + held.iter().map(|h| h.size).sum::<u64>();
    if total <= limits.cap {
        return;
    }
    held.sort_by(|a, b| b.age.cmp(&a.age).then_with(|| a.name.cmp(&b.name)));
    let mut kept = Vec::with_capacity(held.len());
    for entry in held.drain(..) {
        if total > limits.cap
            && entry.age >= limits.recent_floor
            && removable(&entry)
            && std::fs::remove_file(&entry.path).is_ok()
        {
            total -= entry.size;
            report.entries += 1;
            report.bytes += entry.size;
        } else {
            kept.push(entry);
        }
    }
    *held = kept;
}

/// `<16 lowercase hex>` and the rest of the name, when the name starts that way.
fn hex_stem(name: &str) -> Option<(u64, &str)> {
    let (stem, rest) = name.split_at_checked(16)?;
    stem.bytes()
        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        .then(|| u64::from_str_radix(stem, 16).ok().map(|key| (key, rest)))?
}

/// The key of an entry named exactly `<16 hex>.ktx2`.
fn entry_key(name: &str) -> Option<u64> {
    hex_stem(name).and_then(|(key, rest)| (rest == ".ktx2").then_some(key))
}

/// A writer's temp: exactly `<16 hex>.<digits>.tmp`.
fn is_temp_name(name: &str) -> bool {
    hex_stem(name).is_some_and(|(_, rest)| {
        rest.strip_prefix('.')
            .and_then(|r| r.strip_suffix(".tmp"))
            .is_some_and(|pid| !pid.is_empty() && pid.bytes().all(|b| b.is_ascii_digit()))
    })
}

/// One slot's six layers of every mip as raw `Rgba16Float` bytes: per mip, the faces back to back
/// with tight rows (the layout of a stored entry).
///
/// # Errors
/// A GPU fault (`L2010` / `L2011`), a stalled GPU (`L2013`), or `L2005`-class failure to poll or map
/// the readback: a fault the device reported is the cause and wins.
pub(crate) fn read_slot(
    gpu: &Gpu,
    array: &wgpu::Texture,
    slot: u32,
) -> Result<Vec<Vec<u8>>, Diagnostic> {
    let device = gpu.device();
    (0..array.mip_level_count())
        .map(|mip| {
            let edge = (array.width() >> mip).max(1);
            let tight = edge * TEXEL_BYTES;
            let row = tight.div_ceil(256) * 256;
            let buffer = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("probe slot readback"),
                size: u64::from(row * edge * 6),
                usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                mapped_at_creation: false,
            });
            let mut encoder =
                device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: None });
            encoder.copy_texture_to_buffer(
                slot_copy(array, slot, mip),
                wgpu::TexelCopyBufferInfo {
                    buffer: &buffer,
                    layout: wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(row),
                        rows_per_image: Some(edge),
                    },
                },
                wgpu::Extent3d {
                    width: edge,
                    height: edge,
                    depth_or_array_layers: 6,
                },
            );
            gpu.submit(encoder.finish());
            let (tx, rx) = std::sync::mpsc::channel();
            buffer.slice(..).map_async(wgpu::MapMode::Read, move |r| {
                let _ = tx.send(r);
            });
            let poll = gpu.wait()?;
            let mapped = match poll {
                Ok(_) => rx
                    .recv()
                    .map_err(|e| e.to_string())
                    .and_then(|r| r.map_err(|e| e.to_string()))
                    .and_then(|()| {
                        buffer
                            .slice(..)
                            .get_mapped_range()
                            .map_err(|e| e.to_string())
                    }),
                Err(e) => Err(e.to_string()),
            };
            let mapped = mapped.map_err(|reason| {
                gpu.take_fault().unwrap_or_else(|| {
                    Diagnostic::new(
                        ludion_core::codes::code::RENDER_GPU_ERROR,
                        format!("the probe slot readback failed: {reason}"),
                    )
                })
            })?;
            let mut out = Vec::with_capacity((tight * edge * 6) as usize);
            for rows in mapped.chunks_exact(row as usize) {
                out.extend_from_slice(&rows[..tight as usize]);
            }
            drop(mapped);
            buffer.unmap();
            Ok(out)
        })
        .collect()
}

/// Uploads `levels` (as [`read_slot`] returns them) into `slot`'s six layers.
pub(crate) fn write_slot(gpu: &Gpu, array: &wgpu::Texture, slot: u32, levels: &[Vec<u8>]) {
    for (mip, data) in levels.iter().enumerate() {
        let edge = (array.width() >> mip).max(1);
        gpu.queue().write_texture(
            slot_copy(array, slot, mip as u32),
            data,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(edge * TEXEL_BYTES),
                rows_per_image: Some(edge),
            },
            wgpu::Extent3d {
                width: edge,
                height: edge,
                depth_or_array_layers: 6,
            },
        );
    }
}

fn slot_copy(array: &wgpu::Texture, slot: u32, mip: u32) -> wgpu::TexelCopyTextureInfo<'_> {
    wgpu::TexelCopyTextureInfo {
        texture: array,
        mip_level: mip,
        origin: wgpu::Origin3d {
            x: 0,
            y: 0,
            z: slot * 6,
        },
        aspect: wgpu::TextureAspect::All,
    }
}

#[cfg(test)]
#[allow(clippy::disallowed_methods)] // tests set and read mtimes on the wall clock
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::probe::{ProbeData, ProbeVolume};
    use crate::probe_capture::face_scene;
    use crate::probe_capture::tests::{array_bytes, lit_scene, probe_at, resolve};
    use crate::render::Renderer;
    use crate::scene::{
        EnvironmentData, GiData, MapImage, MeshData, MeshTextures, PointLightData, PostData,
        SkinJoint, SpotLightData, SpriteInstance, TextureImage, TextureWrap, TonemapOperator,
        WorldVoxelGrid,
    };
    use ludion_core::math::glam::{Mat4, Quat};

    #[test]
    #[cfg(unix)]
    fn a_link_at_the_temp_name_is_not_written_through() {
        let dir = std::env::temp_dir().join(format!("ludion-probe-link-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("store")).unwrap();
        let (store, outside) = (dir.join("store"), dir.join("outside"));
        std::fs::write(&outside, "keep").unwrap();
        let temp = entry_path(&store, 7).with_extension(format!("{}.tmp", std::process::id()));
        std::os::unix::fs::symlink(&outside, &temp).unwrap();
        let cube = ProbeCube {
            levels: vec![vec![0; 48]],
            emissive: None,
            sunlight: None,
            irradiance: [[0.0; 3]; 6],
        };
        write_entry(&store, 7, 1, &cube);
        assert_eq!(std::fs::read(&outside).unwrap(), b"keep");
        assert!(entry_path(&store, 7).symlink_metadata().unwrap().is_file());
        assert_eq!(read_entry(&store, 7, 1, 1), Some(cube));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    struct Fixture {
        scene: RenderScene,
        toggles: Quality,
        quality: QualityParams,
        code: u64,
        face: u32,
        position: Vec3,
    }

    fn source_map(hash: u64) -> MeshTexture {
        MeshTexture {
            image: MapImage::Source(Arc::new(TextureImage {
                width: 1,
                height: 1,
                rgba: vec![255; 4],
                hash,
                filter_linear: false,
                premultiplied_on_load: false,
                mean: [1.0; 4],
            })),
            wrap: TextureWrap::Repeat,
        }
    }

    fn asset(hash: u64) -> MeshData {
        MeshData {
            positions: vec![0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0],
            normals: vec![0.0, 0.0, 1.0, 0.0, 0.0, 1.0, 0.0, 0.0, 1.0],
            colors: vec![1.0; 12],
            materials: vec![1.0, 0.0, 0.0, 1.0, 0.0, 0.0, 1.0, 0.0, 0.0],
            porosity: [crate::DEFAULT_POROSITY].repeat(3),
            uvs: vec![0.0; 6],
            tangents: vec![1.0, 0.0, 0.0, 1.0, 1.0, 0.0, 0.0, 1.0, 1.0, 0.0, 0.0, 1.0],
            weights: vec![1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0],
            bone_indices: vec![0; 12],
            skin_joints: Vec::new(),
            textures: Some(MeshTextures {
                base_color: Some(source_map(5)),
                metallic_roughness: None,
                normal: None,
                occlusion: None,
                emissive: None,
                normal_scale: 1.0,
                occlusion_strength: 1.0,
                alpha_cutoff: None,
            }),
            authored_material: false,
            base_color_mean: [1.0; 4],
            rim: None,
            blend: false,
            double_sided: false,
            indices: vec![0, 1, 2],
            hash,
            lods: Vec::new(),
        }
    }

    fn skin_joint() -> SkinJoint {
        SkinJoint {
            name: "root".to_owned(),
            parent: None,
            rest_local: Mat4::IDENTITY,
            rest_translation: Vec3::ZERO,
            rest_rotation: Quat::IDENTITY,
            rest_scale: Vec3::ONE,
            inverse_bind: Mat4::IDENTITY,
            rest: Mat4::IDENTITY,
        }
    }

    fn skinned_asset(hash: u64) -> MeshData {
        MeshData {
            skin_joints: vec![skin_joint()],
            ..asset(hash)
        }
    }

    fn point_light(x: f32) -> PointLightData {
        PointLightData {
            position: Vec3::new(x, 2.0, 3.0),
            color: Vec3::ONE,
            intensity: 5.0,
            range: 8.0,
            dynamic: false,
            shadow: None,
            scatter: 0.0,
        }
    }

    fn spot_light(range: f32) -> SpotLightData {
        SpotLightData {
            position: Vec3::new(0.0, 4.0, 0.0),
            direction: Vec3::NEG_Y,
            color: Vec3::ONE,
            intensity: 5.0,
            range,
            cos_inner: 0.9,
            cos_outer: 0.8,
            dynamic: false,
            shadow: None,
            scatter: 0.0,
        }
    }

    /// Meshes 1 and 2 are skinned instances of assets 0 and 1, reading palette entries 0 and 1.
    fn fixture() -> Fixture {
        let mut scene = lit_scene();
        scene.probes.clear();
        scene.mesh_assets = vec![Arc::new(skinned_asset(11)), Arc::new(skinned_asset(12))];
        for (i, mesh) in scene.meshes.iter_mut().skip(1).take(2).enumerate() {
            mesh.shape = MeshShape::Asset(i);
            mesh.bone_offset = 1 + i as u32;
        }
        scene.lights = vec![point_light(1.0), point_light(2.0)];
        scene.spot_lights = vec![spot_light(9.0), spot_light(11.0)];
        scene.voxel = Some(Arc::new(
            WorldVoxelGrid {
                origin: Vec3::ZERO,
                cell_size: 1.0,
                extent: [1, 1, 1],
                occupancy: vec![true],
                albedo: vec![[1.0; 4]],
                emissive: vec![0.0],
                hash: 0,
            }
            .sealed(),
        ));
        scene.gi = Some(GiData {
            probe_spacing: 1.0,
            normal_bias: 0.1,
            sky_visibility: 1.0,
            bounce: 0.5,
            count: [1, 1, 1],
            origin: Vec3::ZERO,
            span: Vec3::ONE,
        });
        scene.bone_palette = vec![Mat4::IDENTITY, Mat4::from_translation(Vec3::Z)];
        scene.post = Some(PostData::default());
        Fixture {
            scene,
            toggles: Quality::FULL,
            quality: QualityParams::MEDIUM,
            code: 7,
            face: 64,
            position: Vec3::new(0.0, 1.5, 0.0),
        }
    }

    /// The key as `Probes::resolve` computes it: through the face scene.
    fn key_of(f: &Fixture) -> u64 {
        let world = world_key(
            &face_scene(&f.scene, Vec3::ZERO, 0),
            &f.toggles,
            &f.quality,
            f.code,
            f.face,
        );
        probe_key(world, f.position)
    }

    #[test]
    fn the_same_input_gives_the_same_key() {
        assert_eq!(key_of(&fixture()), key_of(&fixture()));
    }

    #[test]
    fn a_static_prefix_keys_as_its_instances() {
        use crate::scene::StaticRange;
        let mut f = fixture();
        let base = key_of(&f);
        let range =
            |f: &Fixture| StaticRange::of(&f.scene.meshes.slice(..1), &f.scene.mesh_assets[..1]);
        f.scene.statics = range(&f);
        assert_eq!(key_of(&f), base, "marking a prefix static leaves the key");
        f.scene.meshes[0].model *= Mat4::from_translation(Vec3::X);
        f.scene.statics = range(&f);
        assert_ne!(key_of(&f), base, "a moved static re-keys");
        let moved = key_of(&f);
        f.scene.meshes[1].color[0] = 0.25;
        assert_ne!(key_of(&f), moved, "the tail stays keyed");
    }

    #[test]
    fn the_key_ignores_record_order() {
        let base = key_of(&fixture());
        let mut f = fixture();
        f.scene.meshes.reverse();
        f.scene.mesh_assets.reverse();
        for mesh in f.scene.meshes.iter_mut() {
            if let MeshShape::Asset(i) = mesh.shape {
                mesh.shape = MeshShape::Asset(1 - i);
            }
        }
        f.scene.lights.reverse();
        f.scene.spot_lights.reverse();
        assert_eq!(key_of(&f), base);
    }

    #[test]
    fn the_key_ignores_palette_order() {
        let base = key_of(&fixture());
        let mut f = fixture();
        f.scene.bone_palette.swap(0, 1);
        f.scene.meshes[1].bone_offset = 2;
        f.scene.meshes[2].bone_offset = 1;
        assert_eq!(key_of(&f), base);
        f.scene.bone_palette[0] = Mat4::from_translation(Vec3::Y);
        assert_ne!(key_of(&f), base, "a changed palette matrix re-keys");
    }

    #[test]
    fn a_duplicate_instance_moves_the_key() {
        let base = key_of(&fixture());
        let mut f = fixture();
        let copy = f.scene.meshes[0];
        f.scene.meshes.push(copy);
        assert_ne!(key_of(&f), base);
    }

    #[test]
    fn light_scatter_never_re_keys_a_capture() {
        let base = key_of(&fixture());
        let mut f = fixture();
        f.scene.lights[0].scatter = 2.0;
        f.scene.spot_lights[0].scatter = 0.5;
        assert_eq!(key_of(&f), base);
    }

    #[test]
    fn a_terrain_moves_the_world_key() {
        let terrain = |hash: u64, color: f32, cast: bool| {
            let draw = crate::TerrainDraw::new(
                [2, 2],
                1.0,
                Vec3::ZERO,
                vec![0.0; 4].into(),
                vec![[0.0, 1.0, 0.0]; 4].into(),
                [color; 3],
                0.9,
                hash,
            )
            .expect("a valid terrain");
            Some(draw.with_cast_shadows(cast))
        };
        let layered = |porosity: f32, weights_hash: u64| {
            let draw = terrain(1, 0.5, true).expect("a ground");
            let layer = crate::TerrainLayer {
                porosity,
                ..draw.layers()[0]
            };
            let weights = vec![[255, 0, 0, 0, 0, 0, 0, 0]; 4];
            Some(
                draw.with_layers(vec![layer], weights.into(), weights_hash)
                    .expect("valid layers"),
            )
        };
        let mapped = |identity: u64, tiling: f32| {
            let image = crate::TextureImage {
                width: 1,
                height: 1,
                rgba: vec![255; 4],
                hash: identity,
                filter_linear: true,
                premultiplied_on_load: false,
                mean: [1.0; 4],
            };
            let maps = crate::TerrainLayerMaps {
                albedo: Some(crate::MapImage::Source(Arc::new(image))),
                surface: None,
                tiling,
                projection: crate::TerrainProjection::Top,
                normal_scale: 1.0,
                occlusion_strength: 1.0,
            };
            let draw = layered(0.5, 7).expect("a ground");
            Some(draw.with_layer_maps(vec![maps]).expect("valid maps"))
        };
        let mut f = fixture();
        f.scene.terrain = mapped(3, 0.25);
        let textured = key_of(&f);
        for (name, changed) in [
            ("a map identity", mapped(4, 0.25)),
            ("a tiling", mapped(3, 0.5)),
        ] {
            f.scene.terrain = changed;
            assert_ne!(key_of(&f), textured, "{name}");
        }
        f.scene.terrain = layered(0.5, 7);
        let one = key_of(&f);
        for (name, changed) in [
            ("a layer", layered(0.25, 7)),
            ("the weights hash", layered(0.5, 8)),
        ] {
            f.scene.terrain = changed;
            assert_ne!(key_of(&f), one, "{name}");
        }
        f.scene.terrain = None;
        let bare = key_of(&f);
        f.scene.terrain = terrain(1, 0.5, true);
        let ground = key_of(&f);
        assert_ne!(ground, bare, "adding a ground");
        for (name, changed) in [
            ("content hash", terrain(2, 0.5, true)),
            ("base colour", terrain(1, 0.25, true)),
            ("cast shadows", terrain(1, 0.5, false)),
        ] {
            f.scene.terrain = changed;
            assert_ne!(key_of(&f), ground, "{name}");
        }
        let ringed = |side: u32, spacing: f32, hash: u64, weights_hash: u64| {
            let up = [0.0, 1.0, 0.0];
            let points = (side * side) as usize;
            let far = crate::TerrainFar::new(
                [side, side],
                spacing,
                vec![0.0; points].into(),
                vec![up; points].into(),
                hash,
            )
            .expect("a valid ring")
            .with_weights(
                vec![[255, 0, 0, 0, 0, 0, 0, 0]; points].into(),
                weights_hash,
            )
            .expect("valid weights");
            let draw = terrain(1, 0.5, true).expect("a ground");
            Some(draw.with_far(far).expect("a ring that fits"))
        };
        f.scene.terrain = ringed(5, 8.0, 1, 1);
        let ring = key_of(&f);
        assert_ne!(ring, ground, "adding a ring");
        for (name, changed) in [
            ("the ring's hash", ringed(5, 8.0, 2, 1)),
            ("the ring's size", ringed(9, 8.0, 1, 1)),
            ("the ring's spacing", ringed(5, 16.0, 1, 1)),
            ("the ring's weights hash", ringed(5, 8.0, 1, 2)),
        ] {
            f.scene.terrain = changed;
            assert_ne!(key_of(&f), ring, "{name}");
        }
        f.scene.terrain = None;
        assert_eq!(key_of(&f), bare);
    }

    #[test]
    fn each_capture_input_moves_the_key() {
        type Case = (&'static str, fn(&mut Fixture));
        let cases: &[Case] = &[
            ("mesh transform", |f| {
                f.scene.meshes[1].model *= Mat4::from_translation(Vec3::X)
            }),
            ("mesh colour", |f| f.scene.meshes[1].color[0] = 0.5),
            ("mesh material", |f| f.scene.meshes[1].material[0] = 0.9),
            ("mesh wrap", |f| f.scene.meshes[1].wrap = 0.5),
            ("mesh data hash", |f| {
                let mut mesh = (*f.scene.mesh_assets[0]).clone();
                mesh.hash += 1;
                f.scene.mesh_assets[0] = Arc::new(mesh);
            }),
            ("map identity", |f| {
                let mut mesh = (*f.scene.mesh_assets[0]).clone();
                let textures = mesh.textures.as_mut().unwrap();
                textures.base_color.as_mut().unwrap().image =
                    MapImage::Cooked(Arc::new(crate::scene::CookedMap {
                        key: 6,
                        image: ludion_assets::cooked::CompressedImage {
                            format: ludion_assets::cooked::CompressedFormat::Bc7,
                            srgb: true,
                            width: 4,
                            height: 4,
                            levels: vec![vec![0; 16]],
                            mean: [1.0; 4],
                        },
                    }));
                f.scene.mesh_assets[0] = Arc::new(mesh);
            }),
            ("map wrap", |f| {
                let mut mesh = (*f.scene.mesh_assets[0]).clone();
                mesh.textures
                    .as_mut()
                    .unwrap()
                    .base_color
                    .as_mut()
                    .unwrap()
                    .wrap = TextureWrap::Clamp;
                f.scene.mesh_assets[0] = Arc::new(mesh);
            }),
            ("point light", |f| f.scene.lights[0].intensity = 6.0),
            ("spot light", |f| f.scene.spot_lights[0].range = 10.0),
            ("sun direction", |f| {
                f.scene.sun.as_mut().unwrap().direction = Vec3::NEG_Y
            }),
            ("sky colour", |f| {
                f.scene.environment.as_mut().unwrap().sky_zenith[0] = 0.9
            }),
            ("ambient", |f| f.scene.ambient[0] += 0.1),
            ("gi", |f| f.scene.gi.as_mut().unwrap().bounce = 0.9),
            ("voxel hash", |f| {
                let mut grid = (**f.scene.voxel.as_ref().unwrap()).clone();
                grid.albedo[0] = [0.5; 4];
                f.scene.voxel = Some(Arc::new(grid.sealed()));
            }),
            ("bone palette", |f| {
                f.scene.bone_palette[0] = Mat4::from_translation(Vec3::Y)
            }),
            ("second mesh asset hash", |f| {
                let mut mesh = (*f.scene.mesh_assets[1]).clone();
                mesh.hash += 1;
                f.scene.mesh_assets[1] = Arc::new(mesh);
            }),
            ("normal scale", |f| {
                let mut mesh = (*f.scene.mesh_assets[0]).clone();
                mesh.textures.as_mut().unwrap().normal_scale = 2.0;
                f.scene.mesh_assets[0] = Arc::new(mesh);
            }),
            ("quality", |f| f.quality = QualityParams::LOW),
            ("shadows toggle", |f| f.toggles.shadows = false),
            ("dynamic gi toggle", |f| f.toggles.gi_dynamic = false),
            ("shader code", |f| f.code += 1),
            ("face size", |f| f.face = 128),
            ("position", |f| f.position.x += 1.0),
        ];
        let base = key_of(&fixture());
        let mut seen = vec![base];
        for (name, mutate) in cases {
            let mut f = fixture();
            mutate(&mut f);
            let key = key_of(&f);
            assert!(!seen.contains(&key), "{name} did not move the key");
            seen.push(key);
        }
    }

    #[test]
    fn non_capture_inputs_leave_the_key() {
        let base = key_of(&fixture());
        type Case = (&'static str, fn(&mut Fixture));
        let cases: &[Case] = &[
            ("a sprite", |f| {
                f.scene.sprites.push(SpriteInstance {
                    center: Vec3::ZERO,
                    right: Vec3::X,
                    up: Vec3::Y,
                    color: [1.0; 4],
                    texture: None,
                    uv: SpriteInstance::FULL_UV,
                    lit: true,
                    cloud_per_pixel: false,
                    layer: 0,
                    additive: false,
                    flash: 0.0,
                    flash_color: [1.0; 3],
                    uv_repeat: SpriteInstance::NO_TILING,
                    uv_offset: [0.0; 2],
                    medium: 1.0,
                })
            }),
            ("the sun disc", |f| {
                let env: &mut EnvironmentData = f.scene.environment.as_mut().unwrap();
                env.sun_disc_size = 0.05;
                env.sun_disc_intensity = 10.0;
            }),
            ("ssr", |f| f.scene.post.as_mut().unwrap().ssr = 0.7),
            ("post", |f| {
                let post = f.scene.post.as_mut().unwrap();
                post.exposure = 2.0;
                post.bloom_strength = 0.9;
                post.tonemap = TonemapOperator::Aces;
                post.fog_density = 0.2;
            }),
            ("the camera", |f| {
                f.scene.camera.position += Vec3::new(5.0, 1.0, 2.0)
            }),
            ("probe priority, blend and shape", |f| {
                f.scene.probes = vec![ProbeData {
                    entity: ludion_core::ids::EntityId::new(3, 0),
                    position: f.position,
                    world_position: f.position,
                    rotation: Quat::from_rotation_y(0.5),
                    volume: ProbeVolume::Box {
                        extent: Vec3::splat(4.0),
                    },
                    blend: 2.0,
                    priority: 9,
                }];
            }),
        ];
        for (name, mutate) in cases {
            let mut f = fixture();
            mutate(&mut f);
            assert_eq!(key_of(&f), base, "{name} moved the key");
        }
    }

    fn temp_store(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("ludion-probe-store-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    fn two_probe_scene() -> RenderScene {
        let mut scene = lit_scene();
        scene.probes = vec![
            probe_at(1, Vec3::new(0.0, 1.5, 0.0)),
            probe_at(2, Vec3::new(-5.0, 1.0, -4.0)),
        ];
        scene
    }

    fn with_store(dir: Option<&PathBuf>, what: &str) -> Option<Renderer> {
        let mut r = match Renderer::new() {
            Ok(r) => r,
            Err(d) if ludion_core::require_gpu::is_no_adapter(std::slice::from_ref(&d)) => {
                eprintln!("SKIPPED {what}: no GPU adapter");
                return None;
            }
            Err(d) => panic!("renderer init failed: {d:?}"),
        };
        r.set_probe_store(dir.cloned());
        Some(r)
    }

    /// (loaded, captured) of the renderer's last resolve.
    fn loaded_captured(r: &Renderer) -> (usize, usize) {
        let probes = r.probe_resolve().probes;
        let loaded = probes.iter().filter(|p| p.loaded).count();
        (loaded, probes.len() - loaded)
    }

    fn entries(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(dir)
            .map(|rd| {
                rd.map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
                    .collect()
            })
            .unwrap_or_default();
        names.sort();
        names
    }

    const DAY: Duration = Duration::from_secs(24 * 3600);

    fn hex(key: u64) -> String {
        format!("{key:016x}")
    }

    /// Writes `name` of `size` bytes, last used `age` before `now`.
    fn put(dir: &Path, name: &str, size: usize, now: SystemTime, age: Duration) {
        std::fs::create_dir_all(dir).unwrap();
        let path = dir.join(name);
        std::fs::write(&path, vec![0u8; size]).unwrap();
        File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(now - age)
            .unwrap();
    }

    fn present(dir: &Path) -> Vec<String> {
        entries(dir)
    }

    fn limits(cap: u64) -> Limits {
        Limits {
            unused_ttl: 14 * DAY,
            recent_floor: DAY,
            cap,
            temp_ttl: Duration::from_secs(3600),
        }
    }

    #[test]
    fn prune_removes_the_old_and_unreferenced() {
        let dir = temp_store("prune-old");
        let now = SystemTime::now();
        put(&dir, &format!("{}.ktx2", hex(1)), 10, now, 15 * DAY);
        put(&dir, &format!("{}.ktx2", hex(2)), 10, now, 13 * DAY);
        let report = prune_store(&dir, &[], now);
        assert_eq!(present(&dir), [format!("{}.ktx2", hex(2))]);
        assert_eq!(
            (report.entries, report.bytes, report.store_bytes),
            (1, 10, 10)
        );
        assert!(!report.over_cap);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn this_warms_key_survives_at_any_age_and_over_the_cap() {
        let dir = temp_store("prune-keep");
        let now = SystemTime::now();
        put(&dir, &format!("{}.ktx2", hex(1)), 100, now, 400 * DAY);
        put(&dir, &format!("{}.ktx2", hex(2)), 100, now, 300 * DAY);
        let report = prune_with(&dir, &[1], now, &limits(50));
        assert_eq!(present(&dir), [format!("{}.ktx2", hex(1))]);
        assert_eq!(report.entries, 1);
        assert!(report.over_cap, "the kept entry alone exceeds the cap");
        assert_eq!(report.store_bytes, 100);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_recent_entry_not_in_keep_survives() {
        let dir = temp_store("prune-recent");
        let now = SystemTime::now();
        put(&dir, &format!("{}.ktx2", hex(3)), 10, now, 2 * DAY);
        prune_store(&dir, &[], now);
        assert_eq!(present(&dir).len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_future_mtime_and_foreign_names_are_kept() {
        let dir = temp_store("prune-foreign");
        let now = SystemTime::now();
        put(&dir, &format!("{}.ktx2", hex(4)), 10, now, Duration::ZERO);
        File::options()
            .write(true)
            .open(dir.join(format!("{}.ktx2", hex(4))))
            .unwrap()
            .set_modified(now + 5 * DAY)
            .unwrap();
        for name in ["notes.ktx2", "junk.tmp", ".x.tmp", "ABCDEF0123456789.ktx2"] {
            put(&dir, name, 10, now, 900 * DAY);
        }
        prune_store(&dir, &[], now);
        assert_eq!(present(&dir).len(), 5, "{:?}", present(&dir));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_live_writers_temp_survives_and_an_aged_one_goes() {
        let dir = temp_store("prune-temp");
        let now = SystemTime::now();
        let fresh = format!("{}.123.tmp", hex(5));
        let aged = format!("{}.456.tmp", hex(6));
        put(&dir, &fresh, 10, now, Duration::from_secs(60));
        put(&dir, &aged, 10, now, Duration::from_secs(2 * 3600));
        let report = prune_store(&dir, &[], now);
        assert_eq!(present(&dir), [fresh]);
        assert_eq!((report.temps, report.entries, report.bytes), (1, 0, 10));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_cap_evicts_oldest_first() {
        let dir = temp_store("prune-cap");
        let now = SystemTime::now();
        for (key, days) in [(1, 10), (2, 8), (3, 6), (4, 4)] {
            put(&dir, &format!("{}.ktx2", hex(key)), 100, now, days * DAY);
        }
        let report = prune_with(&dir, &[], now, &limits(250));
        assert_eq!(
            present(&dir),
            [format!("{}.ktx2", hex(3)), format!("{}.ktx2", hex(4))]
        );
        assert_eq!((report.entries, report.store_bytes), (2, 200));
        assert!(!report.over_cap);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_entry_under_24_hours_survives_over_the_cap() {
        let dir = temp_store("prune-floor");
        let now = SystemTime::now();
        put(&dir, &format!("{}.ktx2", hex(1)), 100, now, 5 * DAY);
        put(&dir, &format!("{}.ktx2", hex(2)), 100, now, DAY / 2);
        put(&dir, &format!("{}.ktx2", hex(3)), 100, now, DAY / 4);
        let report = prune_with(&dir, &[], now, &limits(100));
        assert_eq!(present(&dir).len(), 2);
        assert!(report.over_cap);
        assert_eq!(report.store_bytes, 200);
        assert_eq!(report.entries, 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_missing_store_prunes_nothing() {
        let dir = temp_store("prune-missing");
        assert_eq!(
            prune_store(&dir, &[], SystemTime::now()),
            ProbePrune::default()
        );
    }

    #[test]
    fn stamping_refreshes_the_mtime_and_tolerates_bad_paths() {
        let dir = temp_store("stamp");
        let now = SystemTime::now();
        let name = format!("{}.ktx2", hex(9));
        put(&dir, &name, 10, now, 30 * DAY);
        let path = dir.join(&name);
        let readonly = dir.join("ro.ktx2");
        put(&dir, "ro.ktx2", 1, now, 30 * DAY);
        let mut permissions = std::fs::metadata(&readonly).unwrap().permissions();
        permissions.set_readonly(true);
        std::fs::set_permissions(&readonly, permissions).unwrap();
        let handle = stamp_used(vec![
            dir.join("absent.ktx2"),
            readonly.clone(),
            path.clone(),
        ])
        .unwrap();
        handle.join().unwrap();
        let age = SystemTime::now()
            .duration_since(std::fs::metadata(&path).unwrap().modified().unwrap())
            .unwrap_or_default();
        assert!(age < DAY, "the hit was not stamped: {age:?}");
        let mut permissions = std::fs::metadata(&readonly).unwrap().permissions();
        #[allow(clippy::permissions_set_readonly_false)]
        permissions.set_readonly(false);
        std::fs::set_permissions(&readonly, permissions).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn needs_gpu_a_store_miss_then_hit_gives_identical_bytes() {
        let dir = temp_store("hit");
        let (Some(a), Some(b), Some(c)) = (
            with_store(Some(&dir), "store miss then hit"),
            with_store(Some(&dir), "store miss then hit"),
            with_store(None, "store miss then hit"),
        ) else {
            return;
        };
        let scene = two_probe_scene();
        resolve(&a, &scene);
        assert_eq!(loaded_captured(&a), (0, 2));
        let names = entries(&dir);
        assert_eq!(names.len(), 2, "{names:?}");
        assert!(names.iter().all(|n| n.ends_with(".ktx2")), "{names:?}");

        let old = SystemTime::now() - 30 * DAY;
        for name in &names {
            File::options()
                .write(true)
                .open(dir.join(name))
                .unwrap()
                .set_modified(old)
                .unwrap();
        }
        resolve(&b, &scene);
        assert_eq!(loaded_captured(&b), (2, 0));
        let stamping = b.probes.stamping.borrow_mut().take().expect("a hit stamps");
        stamping.join().unwrap();
        for name in &names {
            let modified = std::fs::metadata(dir.join(name))
                .unwrap()
                .modified()
                .unwrap();
            assert!(modified > old + DAY, "{name} was not stamped on a hit");
        }
        resolve(&c, &scene);
        assert_eq!(loaded_captured(&c), (0, 2));
        let (bytes_a, bytes_b, bytes_c) = (array_bytes(&a), array_bytes(&b), array_bytes(&c));
        assert!(bytes_a.iter().any(|&v| v > 0.0), "the capture is empty");
        assert!(bytes_a == bytes_b, "a store hit differs from the miss");
        assert!(bytes_a == bytes_c, "a store-less capture differs");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn needs_gpu_a_corrupt_entry_is_recaptured() {
        let dir = temp_store("corrupt");
        let (Some(a), Some(b)) = (
            with_store(Some(&dir), "corrupt entry"),
            with_store(Some(&dir), "corrupt entry"),
        ) else {
            return;
        };
        let scene = two_probe_scene();
        resolve(&a, &scene);
        let name = entries(&dir).remove(0);
        let path = dir.join(&name);
        let original = std::fs::read(&path).unwrap();
        std::fs::write(&path, &original[..original.len() / 2]).unwrap();

        resolve(&b, &scene);
        assert_eq!(loaded_captured(&b), (1, 1));
        assert_eq!(std::fs::read(&path).unwrap(), original);
        assert!(array_bytes(&a) == array_bytes(&b));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn needs_gpu_a_changed_world_misses() {
        let dir = temp_store("changed");
        let (Some(a), Some(b)) = (
            with_store(Some(&dir), "changed world"),
            with_store(Some(&dir), "changed world"),
        ) else {
            return;
        };
        let mut scene = two_probe_scene();
        resolve(&a, &scene);
        let before = entries(&dir);
        scene.meshes[1].model *= Mat4::from_translation(Vec3::new(0.0, 0.0, 2.0));
        resolve(&b, &scene);
        assert_eq!(loaded_captured(&b), (0, 2));
        let after = entries(&dir);
        assert_eq!(after.len(), 4, "{after:?}");
        assert!(before.iter().all(|n| after.contains(n)));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
