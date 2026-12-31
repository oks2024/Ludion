//! The GPU side of the pipeline: pipelines, per-frame upload, and pass recording.
//!
//! [`Renderer`] owns a headless [`Gpu`] (from `ludion-render-graph`, reused for adapter selection and
//! the blocking readback) plus every pipeline, the procedural mesh buffers, and the bitmap-font
//! atlas — all built once. [`Renderer::render`] takes a [`RenderScene`], uploads its per-frame
//! resources, and drives the frame graph: for each pass the graph resolves texture views and calls
//! back into [`FrameRecorder`], which records the actual draws. Determinism: the same scene on the
//! same adapter produces byte-identical pixels, across processes.

use std::borrow::Cow;
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};

use bytemuck::{Pod, Zeroable};
use ludion_assets::cooked::{CompressedFormat, CompressedImage, CookTarget};
use ludion_core::diagnostics::Diagnostic;
use ludion_core::math::glam::{Mat4, Vec3, Vec4};
use ludion_core::time::FrameIndex;
use ludion_render_graph::{
    FrameSinks, FrameTiming, Gpu, PassRecorder, PassTimingRing, RecordedPass, RenderedImage,
    StreamReadback, schedule,
};

mod blended;
mod irradiance_view;
mod medium_pass;
mod mesh_batch;
mod mesh_pipeline;
mod motion_blur;
mod rain;
use rain::WetInput;
mod refused_mesh;
pub use refused_mesh::RefusedMesh;
mod silhouette;
mod static_batch;
mod surface_ribbon;
mod terrain_draw;
use terrain_draw::CameraTerrain;
mod ui_polygon;
mod ui_text;
mod views;
use crate::air::{self, Air, AirLight, AirSky};
use crate::atmosphere::Atmosphere;
use crate::cache_eviction::CacheEviction;
use crate::cloud_slab::{CloudSlab, SlabMarch};
use crate::clouds::CloudData;
use crate::compressed::{self, CompressedUploadError};
use crate::compute_shader::ComputeShader;
use crate::cull::{
    AssetBounds, CullVolume, LodView, bounds_table, instance_bounds, instance_lod_radii,
};
use crate::cull_stats::{CullStatsRing, CullViewCount, SampleMeta};
use crate::exposure_readback::{MeterReading, MeterRing};
use crate::frame_observer::{FrameObserver, FramePhase, begin_phase, end_phase};
use crate::gi_bake::{
    BakeInput, GiBake, GiReadback, ResolvedGi, scaled_lattice, static_lights, static_spots,
};
use crate::gi_inject::{GiInject, GiInjectFrame, InjectInput};
use crate::gpu_cull::{
    Chain, CullFrame, CullPipelines, CullTargets, WorldBucket, WorldCullInput, cull_view_names,
    cull_views, world_cull,
};
use crate::graph::{
    AntiAliasing, CullShape, FrameSize, PostChain, build_frame_graph, build_probe_capture_graph,
    pass,
};
use crate::ibl::{Ibl, IblSky, ResolvedEnv};
use crate::local_shadow::{LocalShadowPlan, LocalShadowView, UNSHADOWED, plan_local_shadows};
use crate::mesh::{self, MeshVertex};
use crate::mipgen::{MipGen, mip_level_count};
use crate::probe::{MAX_PROBES, probe_rank};
use crate::probe_capture::{AxisIrradiance, FaceLight, ProbeIrradiance, Probes};
use crate::projector::{
    DecalBatch, DecalPass, MapKey, OcclusionAtlas, ProjectorBlend, kept_ranges, occlusion_atlas,
    occlusion_view, only_ranges, pack_decals, projector_instance, receiver_union,
};
use crate::quality::{Quality, QualityParams};
use crate::reused_buffer::ReusedBuffer;
use crate::scene::{
    DebugSegment, DecalMaps, DropShadowInstance, EnvironmentData, FontDraw, GroundMarkerInstance,
    MapImage, MeshData, MeshShape, MeshTexture, MeshTextures, ParticleInstance, PostData,
    RenderScene, SkyMode, SpriteInstance, TERRAIN_RECEIVER, TextureImage, TextureWrap,
    TonemapOperator, TrailStrip, UiClip, UiClipBox, UiGlowCurve, UiInstance, UiRotation,
    UiShapeGeometry, UiShapeSoft, UiShapeStroke,
};
use crate::screen_effect::{ScreenEffectData, effect_params, ui_segments};
use crate::shader_reload::{
    ReloadTarget, build_ibl, build_mipgen, classify, pipeline_incompatible, validate_wgsl,
};
use crate::shared_prefix::SharedPrefix;
use crate::sky_bake::AtmosphereSky;
use crate::sky_view::Haze;
use crate::smaa_lut;
use crate::star_field::{NebulaData, StarsData};
use crate::sun_cascade::{
    SUN_CASCADE_BIAS_TEXEL, SunCascades, fit_sun_cascades, sun_atlas_grid, sun_atlas_tile,
};
use crate::terrain::gpu::TerrainGpu;
use crate::voxel_bake::VoxelBake;
pub(crate) use mesh_batch::MeshInstanceRaw;
use mesh_batch::{
    Culled, DrawSource, MeshAssetDraw, MeshBatch, MeshDraw, SUN_CULL_VIEW, all_ranges,
    build_mesh_batch, culled_buffers,
};
#[cfg(test)]
use mesh_batch::{
    bucket_asset_instances, instance_fade, instance_flash, instance_material,
    instance_normal_lanes, is_mirrored,
};
use mesh_pipeline::{
    CascadeViewTwins, SceneTwins, build_mesh_capture_pipeline, build_mesh_medium_pipeline,
    build_mesh_pipeline,
};
use static_batch::StaticGpu;
pub(crate) use static_batch::{StaticCopy, StaticSlice, StaticUpdate};
use ui_polygon::{
    UI_POLYGON_VERTEX_ATTRS, UiPolygonVertexRaw, push_ui_fill_glow, push_ui_polygon_verts,
    push_ui_stroke_glow, push_ui_stroke_verts,
};
use ui_text::{UI_TEXT_VERTEX_ATTRS, UiTextVertexRaw, push_ui_text_verts};
pub use views::{dump_scene_frame_graph_json, view_scene};
// The CPU mirror of the WGSL uniform/storage structs and hoisted consts, generated by
// `ludion-shader-bindgen` (`shader_gen.rs`). These replace the former hand-written `*Raw` PODs —
// edit the WGSL and regenerate, never hand-edit the layouts. The module also carries the generated
// binding-index consts (`*_GROUP`/`*_BINDING`), BGL descriptors (`create_*_bgl`), and reflected
// vertex-input lists (`*_VS_MAIN_INPUTS`) the hand-written pipeline attribute literals are
// drift-tested against.
use crate::shader_gen;
use crate::shader_gen::{
    ATLAS_TEX_GROUP, ATMOSPHERE_T_LUT_GROUP, BONE_PALETTE_BINDING, BloomThreshold, CAMERA_BINDING,
    CAMERA_GROUP, CLUSTER_LIGHTS_BINDING, CLUSTER_TABLE_BINDING, Camera, Composite,
    DownsampleParams, ENV_BINDING, ENV_GROUP, ENV_SAMP_BINDING, EnvParams, IRRADIANCE_TEX_BINDING,
    LIGHT_LIST_BINDING, LIGHTS_BINDING, LIGHTS_GROUP, MATERIAL_ALPHA_MASK, MATERIAL_BASE_COLOR,
    MATERIAL_DOUBLE_SIDED, MATERIAL_EMISSIVE, MATERIAL_GROUP, MATERIAL_METALLIC_ROUGHNESS,
    MATERIAL_NORMAL, MATERIAL_OCCLUSION, MeshMaterial, PARTICLE_DEPTH_BINDING,
    PARTICLE_SAMPLER_BINDING, PARTICLE_TEX_BINDING, PARTICLE_TEX_GROUP, PARTICLE_VIEW_BINDING,
    PROFILES_BINDING, PROFILES_GROUP, ParticleView, RECT_TEX_GROUP, ResolveParams,
    SHADOW_VIEW_BINDING, SHADOW_VIEW_GROUP, SKY_GROUP, SLAB_GROUP, SPRITE_TEX_GROUP, SRC_TEX_GROUP,
    SUN_GROUP, Sky, Sun, UI_GROUP, Ui, UpsampleParams, UpscaleParams,
};
// The clustered-forward light payload: the light array, the header uniform and the per-cell index
// tables (`Plan/clustered-forward.md`). The renderer's job with them is upload and bind; which
// lights a cell's list holds is `cluster.rs`'s, and only its.
use crate::cluster::{ClusterBuild, LightUpload, build_lights};

/// The HDR working format (matches [`ludion_render_graph::TextureFormat::Rgba16Float`]).
const HDR_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;
/// The final read-back format (matches `present_target`).
const OUTPUT_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8UnormSrgb;
/// The scene pass's depth format. Must match the graph's `scene_depth` resource
/// ([`ludion_render_graph::TextureFormat::Depth32Float`]): the graph owns the depth texture, this
/// const pins the format the mesh/sprite/text pipelines declare in their depth-stencil state.
const DEPTH_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;

// --- Plain-old-data upload structs ---------------------------------------------------------------
//
// The uniform-buffer PODs (`Camera`, `Light`, `LightHeader`, `Ui`) are generated from the WGSL
// into `shader_gen.rs` and imported above. Only the vertex-buffer structs below stay hand-written —
// their packing / two-buffer split / step modes are CPU-side decisions the WGSL does not express
// (Plan/shader-bindgen.md: vertex-struct generation is out of scope).

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct SpriteInstanceRaw {
    center: [f32; 3],
    right: [f32; 3],
    up: [f32; 3],
    color: [f32; 4],
    /// The sampled sub-rectangle `(u0, v0, u1, v1)`, top-left origin — `(0, 0, 1, 1)` for a whole
    /// texture, one region's rect for an atlas.
    uv: [f32; 4],
    /// Bit flags: `shader_gen::FLAG_LIT` (bit 0) selects lit shading, `shader_gen::FLAG_ADDITIVE`
    /// (bit 1) withholds the output alpha for additive compositing, `shader_gen::FLAG_WRAP` (bit 2)
    /// switches the fragment stage to the wrapping UV path. A `u32` lane rather than a float
    /// one because a UV rect already costs an attribute, so the flags get their own rather than riding
    /// a padding slot.
    flags: u32,
    /// Per-instance hit-flash lane `(flash_color.rgb, amount)` (default `(1, 1, 1, 0)`). Read at
    /// `@location(6)`; the sprite shader lerps the final colour toward `flash_color` by `amount`, and
    /// `amount == 0` is render-identical.
    flash: [f32; 4],
    /// Per-instance tiling lane `(repeat.x, repeat.y, offset.x, offset.y)` (default
    /// `(1, 1, 0, 0)`). Read at `@location(7)`, and only under `FLAG_WRAP` — which is set from
    /// exactly this lane, so the default can never leave the clamping path.
    uv_tile: [f32; 4],
    /// `Sprite.medium`, read at `@location(8)` and passed to the layer's depth pass.
    medium: f32,
}

/// One ground-marker instance: the rigid model matrix, the linear HDR colour, and the footprint
/// already collapsed to the rounded-box SDF's two parameters. Matches `ground_marker.wgsl`'s `VsIn`.
///
/// Collapsing [`GroundMarkerShape`](crate::GroundMarkerShape) here rather than uploading a variant
/// tag keeps disc and capsule branch-free: they differ only in `(half_extent, corner radius)`. A
/// wedge is the one exception: `shape.w` is `1.0` and the `wedge` lane carries its parameters.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct GroundMarkerInstanceRaw {
    model: [[f32; 4]; 4],
    color: [f32; 4],
    /// `(half_extent.x, half_extent.z, corner_radius, kind)` in the marker's local XZ plane; a
    /// wedge packs `(0, 0, outer_radius, 1)` and a ring `(0, 0, radius, 2)`.
    shape: [f32; 4],
    /// A wedge's `(half_angle, inner_radius, fill, grid_spacing)`; zero for disc, segment and ring.
    wedge: [f32; 4],
    /// A wedge's inner-zone colour (the marker colour when none is authored).
    inner_color: [f32; 4],
    /// `(outline_px, grid_px or 0 for no grid, grid_alpha, interior_alpha)`.
    style_a: [f32; 4],
    /// `(inner_alpha, fill_alpha, flicker, seed)`; the seed is below 2^24, an exact float integer.
    style_b: [f32; 4],
    /// A wedge's `(inner_half_angle or -1, 0, 0, 0)`; a ring's `(thickness, fill, dashes, 0)`;
    /// `(-1, 0, 0, 0)` for disc and segment.
    extra: [f32; 4],
    /// `(clip profile offset or -1, wedge outer-profile offset or -1, 0, 0)`; both are float
    /// offsets into the profile buffer, below 2^24, exact float integers.
    clip: [f32; 4],
}

/// One particle instance: the disc's centre, the camera basis it faces along, its linear HDR colour,
/// and the three scalars the shader shapes it with. Matches `particle.wgsl`'s `VsIn`.
///
/// `right`/`up` stay unit vectors with the diameter beside them rather than being pre-scaled into
/// full-extent vectors the way [`SpriteInstanceRaw`] carries them: the shader already multiplies by
/// a padding ratio, and one basis shared by every particle of an emitter is what makes the pack a
/// straight copy. The `additive` flag rides a float lane because it selects inside the fragment
/// shader, where a per-instance `u32` would need its own vertex format for one bit.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct ParticleInstanceRaw {
    center: [f32; 3],
    right: [f32; 3],
    up: [f32; 3],
    color: [f32; 4],
    /// `(size, softness, additive, lit)` — diameter in world units, the falloff shape in `[0, 1]`,
    /// `1.0` for an additive particle and `1.0` for a lit one.
    params: [f32; 4],
    /// `ParticleEmitter.medium`, read at `@location(5)` and passed to the layer's depth pass.
    medium: f32,
    /// `(streak.xyz, shadowed)` at `@location(6)`: the world streak vector (zero for a disc) and
    /// `1.0` for a lit particle that takes shadow taps.
    motion: [f32; 4],
    /// The sampled sheet cell `[u0, v0, u1, v1]` at `@location(7)`.
    uv: [f32; 4],
    /// `(textured, soft, light_wrap, 0)` at `@location(8)`: `1.0` for a textured particle, the
    /// soft-fade distance in metres and the lit particle's wrap.
    extra: [f32; 4],
}

/// One end of a debug line. Matches `debug_line.wgsl`'s `VsIn`.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct DebugLineVertexRaw {
    position: [f32; 3],
    color: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct TextVertexRaw {
    position: [f32; 3],
    uv: [f32; 2],
    color: [f32; 4],
    sdf: f32,
}

/// The `sdf` vertex attribute of both text passes: the SDF's baked spread in atlas texels (at least
/// 1, so `> 0.5` selects the SDF path), or `0.0` for a bitmap face.
fn sdf_attr(font: Option<FontDraw>) -> f32 {
    font.filter(|f| f.sdf)
        .map_or(0.0, |f| f.spread_px.max(1) as f32)
}

/// One weapon-trail triangle-list vertex: world position, straight linear RGBA, `additive` (`1.0`
/// withholds the output alpha under the premultiplied blend) and the medium scale. Matches
/// `trail.wgsl`'s `VsIn`.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
struct TrailVertexRaw {
    position: [f32; 3],
    color: [f32; 4],
    additive: f32,
    medium: f32,
}

/// One screen-space UI rect instance: a pixel-space rect `[x, y, w, h]` (top-left origin, +Y down),
/// a linear RGBA tint, and the sampled UV sub-rect `[u0, v0, u1, v1]` (`[0, 0, 1, 1]` for a whole
/// texture or an untextured fill, a packed region otherwise), then the packed clip (see
/// [`ui_clip_raw`]), the clip boxes' rotation (`clip_t`) and the instance's rotation
/// (`[cos, sin, pivot_x, pivot_y]`, `[1, 0, 0, 0]` unrotated). Matches `ui_rect.wgsl`'s `VsIn`.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct UiRectInstanceRaw {
    rect: [f32; 4],
    color: [f32; 4],
    uv: [f32; 4],
    clip_a: [f32; 4],
    clip_b: [f32; 4],
    clip_r: [f32; 4],
    clip_t: [f32; 4],
    rot: [f32; 4],
}

/// One screen-space UI shape instance, matching `ui_shape.wgsl`'s `VsIn`: the bounds quad
/// `[x, y, w, h]`; `s0 = [origin_x, origin_y, kind, stroke_width]` (kind 0 sector, 1 segment, 2 box);
/// `s1`/`s2` the kind's parameters (see [`ui_shape_raw`]); the fill and stroke colours (zeros when
/// none); the packed clip and the rotation, as on [`UiRectInstanceRaw`]; then the soft rows.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable, PartialEq, Debug)]
struct UiShapeInstanceRaw {
    rect: [f32; 4],
    s0: [f32; 4],
    s1: [f32; 4],
    s2: [f32; 4],
    fill: [f32; 4],
    stroke_color: [f32; 4],
    clip_a: [f32; 4],
    clip_b: [f32; 4],
    clip_r: [f32; 4],
    clip_t: [f32; 4],
    rot: [f32; 4],
    /// `[feather_px, glow_width_px, falloff (0 linear, 1 smooth, 2 exp), gradient_radius_px]`;
    /// zeros when the shape has no soft options.
    soft: [f32; 4],
    glow_color: [f32; 4],
    gradient_outer: [f32; 4],
}

/// Packs a [`UiInstance::Shape`]'s parts. The quad is the geometry's bounds padded by 1 px of
/// anti-aliasing plus the glow width; a sector's `s2` is `[sin m, cos m, sin h, cos h]` for the mid angle `m` and half
/// sweep `h`, and `s1[2]` flags a sweep of a whole turn.
fn ui_shape_raw(
    origin_px: [f32; 2],
    geometry: &UiShapeGeometry,
    fill: Option<[f32; 4]>,
    stroke: Option<UiShapeStroke>,
    soft: &UiShapeSoft,
    clip: &UiClip,
    rotation: &UiRotation,
) -> UiShapeInstanceRaw {
    let stroke_w = stroke.map_or(0.0, |s| s.width_px);
    let [l, t, r, b] = geometry.local_bounds(stroke_w);
    let (kind, s1, s2) = match *geometry {
        UiShapeGeometry::Sector {
            radius_outer,
            radius_inner,
            start,
            sweep,
        } => {
            let half = sweep * 0.5;
            let (sin_m, cos_m) = ludion_core::math::sin_cos(start + half);
            let (sin_h, cos_h) = ludion_core::math::sin_cos(half);
            (
                0.0,
                [
                    radius_outer,
                    radius_inner,
                    f32::from(sweep >= std::f32::consts::TAU),
                    0.0,
                ],
                [sin_m, cos_m, sin_h, cos_h],
            )
        }
        UiShapeGeometry::Segment {
            a,
            b,
            half_width,
            round,
        } => (
            1.0,
            [a[0], a[1], b[0], b[1]],
            [half_width, f32::from(round), 0.0, 0.0],
        ),
        UiShapeGeometry::RoundedBox { half_size, radius } => {
            (2.0, [half_size[0], half_size[1], radius, 0.0], [0.0; 4])
        }
    };
    let [clip_a, clip_b, clip_r, clip_t] = ui_clip_raw(clip);
    let pad = 1.0 + soft.glow.map_or(0.0, |g| g.width_px);
    UiShapeInstanceRaw {
        rect: [
            origin_px[0] + l - pad,
            origin_px[1] + t - pad,
            r - l + 2.0 * pad,
            b - t + 2.0 * pad,
        ],
        s0: [origin_px[0], origin_px[1], kind, stroke_w],
        s1,
        s2,
        fill: soft.gradient.map_or(fill.unwrap_or([0.0; 4]), |g| g.inner),
        stroke_color: stroke.map_or([0.0; 4], |s| s.color),
        clip_a,
        clip_b,
        clip_r,
        clip_t,
        rot: ui_rotation_raw(rotation),
        soft: [
            soft.feather_px,
            soft.glow.map_or(0.0, |g| g.width_px),
            soft.glow.map_or(0.0, |g| glow_curve_code(g.curve)),
            soft.gradient.map_or(0.0, |g| g.radius_px),
        ],
        glow_color: soft.glow.map_or([0.0; 4], |g| g.color),
        gradient_outer: soft.gradient.map_or([0.0; 4], |g| g.outer),
    }
}

/// The fade curve as the shaders read it: 0 linear, 1 smooth, 2 exp.
fn glow_curve_code(curve: UiGlowCurve) -> f32 {
    match curve {
        UiGlowCurve::Linear => 0.0,
        UiGlowCurve::Smooth => 1.0,
        UiGlowCurve::Exp => 2.0,
    }
}

/// `(cos, sin)` of a UI rotation. Exactly 0 radians is `(1, 0)` without trig, so an unrotated
/// element packs the identity the shaders test for.
fn ui_cos_sin(radians: f32) -> (f32, f32) {
    if radians == 0.0 {
        (1.0, 0.0)
    } else {
        let (sin, cos) = ludion_core::math::sin_cos(radians);
        (cos, sin)
    }
}

/// Packs a [`UiRotation`] as `[cos, sin, pivot_x, pivot_y]`; `[1, 0, 0, 0]` when unrotated.
fn ui_rotation_raw(rotation: &UiRotation) -> [f32; 4] {
    if rotation.radians == 0.0 {
        return [1.0, 0.0, 0.0, 0.0];
    }
    let (cos, sin) = ui_cos_sin(rotation.radians);
    [cos, sin, rotation.pivot_px[0], rotation.pivot_px[1]]
}

/// Packs a [`UiClip`] as `[clip_a, clip_b, clip_r, clip_t]`: each box's `[x, y, w, h]`, then
/// `[radius_a, radius_b, on_a, on_b]` with the flags exactly `0.0` or `1.0`, then
/// `[cos_a, sin_a, cos_b, sin_b]` of the boxes' rotation (`[1, 0, 1, 0]` unrotated).
fn ui_clip_raw(clip: &UiClip) -> [[f32; 4]; 4] {
    let [a, b] = clip.boxes;
    let rect = |slot: Option<UiClipBox>| slot.map_or([0.0; 4], |b| b.rect_px);
    let radius = |slot: Option<UiClipBox>| slot.map_or(0.0, |b| b.radius_px);
    let on = |slot: Option<UiClipBox>| f32::from(slot.is_some());
    let cs = |slot: Option<UiClipBox>| ui_cos_sin(slot.map_or(0.0, |b| b.radians));
    let ((ca, sa), (cb, sb)) = (cs(a), cs(b));
    [
        rect(a),
        rect(b),
        [radius(a), radius(b), on(a), on(b)],
        [ca, sa, cb, sb],
    ]
}

/// One physical GPU texture plus its default view.
///
/// Cloning clones wgpu's reference-counted handles (cheap — an `Arc` bump each), not the pixels, so a
/// cached texture can be handed to a per-frame draw list without re-uploading.
#[derive(Clone)]
struct GpuTexture {
    texture: wgpu::Texture,
    view: wgpu::TextureView,
}

/// The two SMAA lookup tables the weight pass reads: the area table (`Rg8Unorm`) and the search
/// table (`R8Unorm`), generated by [`crate::smaa_lut`].
struct SmaaLuts {
    area: GpuTexture,
    search: GpuTexture,
}

impl SmaaLuts {
    fn upload(gpu: &Gpu) -> Self {
        let table = |(width, height): (u32, u32), format, bytes_per_texel: u32, data: Vec<u8>| {
            let texture = gpu.device().create_texture(&wgpu::TextureDescriptor {
                label: Some("smaa table"),
                size: wgpu::Extent3d {
                    width,
                    height,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            });
            gpu.queue().write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &texture,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                &data,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(width * bytes_per_texel),
                    rows_per_image: Some(height),
                },
                wgpu::Extent3d {
                    width,
                    height,
                    depth_or_array_layers: 1,
                },
            );
            let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
            GpuTexture { texture, view }
        };
        Self {
            area: table(
                smaa_lut::AREA_TEX_SIZE,
                wgpu::TextureFormat::Rg8Unorm,
                2,
                smaa_lut::area_tex(),
            ),
            search: table(
                smaa_lut::SEARCH_TEX_SIZE,
                wgpu::TextureFormat::R8Unorm,
                1,
                smaa_lut::search_tex(),
            ),
        }
    }
}

/// How a mesh map's texels are stored on the GPU. Part of [`MeshTextureKey`] so a cooked map and the
/// source map it was cooked from never alias one cache entry.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum MapEncoding {
    Rgba8,
    Bc7,
    Astc4x4,
}

impl From<CompressedFormat> for MapEncoding {
    fn from(format: CompressedFormat) -> Self {
        match format {
            CompressedFormat::Bc7 => MapEncoding::Bc7,
            CompressedFormat::Astc4x4 => MapEncoding::Astc4x4,
        }
    }
}

/// The mesh texture cache key: the map's content hash, its sRGB role and how it is stored.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
struct MeshTextureKey {
    hash: u64,
    srgb: bool,
    encoding: MapEncoding,
    /// The mask cutoff's bits, for a base-colour map whose mips preserve coverage.
    alpha_cutoff: Option<u32>,
}

/// The procedural vertex buffer for one primitive shape.
struct MeshBuffer {
    buffer: wgpu::Buffer,
    vertex_count: u32,
}

/// An asset mesh's GPU buffers: an indexed [`MeshVertex`] vertex buffer plus its index buffer.
///
/// Cloning clones wgpu's reference-counted buffer handles (an `Arc` bump each), not the vertex/index
/// bytes — so a cached asset mesh is handed to a per-frame draw list without re-uploading, exactly
/// like [`GpuTexture`].
#[derive(Clone)]
struct MeshAssetGpu {
    vertices: wgpu::Buffer,
    indices: wgpu::Buffer,
    vertex_count: u32,
    index_count: u32,
    /// The object-space box of the vertices and, for a skinned asset, its posed-bounds data, cached
    /// with the upload for per-view shadow culling.
    bounds: AssetBounds,
    /// Whether the mesh draws through the cull-none variant, with its back faces shaded.
    double_sided: bool,
    /// Whether the material is `alpha_mode: mask`, which the shadow casters draw through the cutout
    /// pipeline (a map-less mask counts: the vertex-colour alpha alone can cut).
    cutout: bool,
    /// The mesh pass's group-4 material bind group — the maps this mesh's material carries, the 1×1
    /// defaults in the slots it does not, and the `flags` word that decides which the shader reads.
    /// Built with the upload because the cache key ([`MeshData::hash`]) moves whenever the document
    /// does, so one bind group per upload can never describe a stale material.
    material_bg: wgpu::BindGroup,
    /// The coarser levels of the mesh's LOD chain, finest first; empty without one. Each is a full
    /// upload with its own buffers and material bind group (the base's draw key, its own maps).
    levels: Vec<MeshAssetGpu>,
    /// `screen_size` of each of [`levels`](Self::levels), strictly decreasing.
    screen: Vec<f32>,
    /// The vertex and index counts of a mesh over the buffer limit, whose buffers are a placeholder.
    refused: Option<(u64, u64)>,
}

/// The 1×1 textures bound wherever a material group's slot carries no map. They keep every bind group
/// complete while the group's `flags` word keeps the shader from ever sampling one
/// (`Plan/textured-pbr.md` G4) — the role [`Renderer::fallback_hdr`] plays for the graph's conditional
/// inputs. The base-colour slot takes [`Renderer::white`], which is already a 1×1 sRGB white, so only
/// the other three colour spaces live here.
struct MaterialDefaults {
    /// White in a linear space — the metallic-roughness and occlusion slots.
    white_linear: GpuTexture,
    /// `(128, 128, 255)`: the texel an unperturbed tangent-space normal encodes as, linear.
    flat_normal: GpuTexture,
    /// Black, sRGB — the emissive slot.
    black_srgb: GpuTexture,
}

/// Cumulative GPU uploads since a [`Renderer`] was created, one per cache miss: a loose texture,
/// a mesh material map, a mesh asset. A cache hit — an entry the previous frame also referenced —
/// never counts, so the difference between two readings is what a scene change had to upload.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct GpuUploads {
    /// Loose scene textures (sprites, atlas colour maps).
    pub textures: u64,
    /// Mesh material maps (base colour, normal, and so on).
    pub mesh_maps: u64,
    /// Asset meshes.
    pub mesh_assets: u64,
    /// Finished surface ribbon chunks.
    pub ribbon_chunks: u64,
}

/// The renderer: a reusable GPU context with all pipelines, mesh buffers, and the font atlas.
pub struct Renderer {
    gpu: Gpu,
    /// Every bind group layout, indexed by [`LayoutId`] — one per unified WGSL name-set
    /// (Plan/shader-bindgen.md decision 13), not one per shader (`mesh` binds five of them,
    /// `ui_rect` two).
    layouts: Layouts,
    /// Every render pipeline, indexed by [`ShaderId`] — reached through
    /// [`pipeline`](Renderer::pipeline), replaced one slot at a time by a hot reload
    /// ([`set_pipeline`](Renderer::set_pipeline)). Boxed: tens of kilobytes inline would overflow
    /// small thread stacks wherever a `Renderer` moves by value.
    pipelines: Box<[ShaderPipelines; SHADER_COUNT]>,
    // Shared resources.
    linear_sampler: wgpu::Sampler,
    /// The one terrain's textures, tree and patch buffers.
    terrain: RefCell<TerrainGpu>,
    nearest_sampler: wgpu::Sampler,
    /// Depth comparison sampler for hardware PCF against the shadow map (`compare: LessEqual`). Fixed
    /// like the other samplers; feeds the mesh pass's group-2 `shadow_samp`.
    comparison_sampler: wgpu::Sampler,
    /// A persistent 1×1 `Depth32Float` texture bound as group-2 `shadow_tex` on a **sunless** frame,
    /// so the static mesh pipeline layout always has a valid group-2 bind group even with no shadow
    /// map in the graph (`Plan/shadow-mapping.md` constraint 6). Never sampled in practice — a sunless
    /// frame's zeroed `Sun` skips the shadow lookup entirely — but a valid texture must still be bound.
    fallback_shadow: GpuTexture,
    /// A persistent 1×1 `R32Float` texture holding 0 (a fresh texture reads as zero), bound as the
    /// projector's `proj_receivers` on a frame with no `decal_receivers` pass. Zero is "no listed
    /// mesh here", which is exact: an `Exclude` list then receives everywhere and an empty `Only`
    /// list nowhere.
    fallback_receivers: GpuTexture,
    /// A persistent 1×1 [`HDR_FORMAT`] texture, bound wherever a conditional HDR input's producing
    /// pass did not run — the mesh group-3 `ao_tex` on a frame with no ambient occlusion, and the
    /// composite's `shafts_tex` and `dof_tex` on one with no light shafts and nothing out of focus.
    /// One stand-in for all three, because it is one texture class and one job: keeping a static
    /// layout satisfied. It is the exact role
    /// [`Renderer::fallback_shadow`] plays for the sun, and it is never sampled — each consumer's
    /// uniform flag is zero then and the shader takes the branch
    /// (`Plan/post-process-pipeline.md` decision 9).
    fallback_hdr: GpuTexture,
    /// A persistent 1×1×1 3D [`HDR_FORMAT`] texture bound as the composite's `lut_tex` when the scene
    /// has no LUT; never sampled (`composite.lut` is zero then).
    fallback_lut: GpuTexture,
    /// The scene's uploaded `.cube` LUT, keyed on [`CubeLut::hash`](ludion_assets::cube::CubeLut::hash):
    /// a different hash replaces it and a scene without a LUT drops it. `RefCell` because the frame
    /// is recorded through `&self`.
    lut_cache: RefCell<Option<(u64, GpuTexture)>>,
    /// The depth a `blend_depth: nearest` group draws against, sized as `scene_depth` and allocated on the
    /// first `nearest` group of the first frame that has one; a frame without one never allocates it.
    scratch_depth_cache: RefCell<Option<(wgpu::Extent3d, wgpu::Texture)>>,
    /// The copy of `scene_depth` a soft particle's fade samples, sized as `scene_depth` and allocated
    /// on the first frame with a soft particle; a frame without one binds the fallback shadow map.
    soft_depth_cache: RefCell<Option<(wgpu::Extent3d, wgpu::Texture)>>,
    /// The zero `ParticleView` a frame without a soft particle binds; its fade never reads it.
    fallback_particle_view: wgpu::Buffer,
    /// The cube-array view the reflections pass binds when no probe was captured; never sampled.
    fallback_probe_cubes: wgpu::TextureView,
    /// The zero probe list and the one-word cluster mask every mesh draw but a blended one binds at
    /// the reflection slots of group 3; never read.
    fallback_probe_list: wgpu::Buffer,
    fallback_probe_mask: wgpu::Buffer,
    meshes: [MeshBuffer; 3],
    white: GpuTexture,
    atlas: GpuTexture,
    /// Uploaded scene textures, keyed on `(`[`TextureImage::hash`]`, `[`TextureImage::premultiplied_on_load`]`)`
    /// — upload on a miss, reuse on a hit. The flag is in the key because one PNG read as a loose texture (premultiplied)
    /// and as an atlas colour map (stored bytes) shares a hash but not its pixels.
    /// A main frame evicts the entries it does not reference, so the cache holds one frame's working
    /// set and a scene change cannot leak textures. An entry referenced every frame is not re-uploaded
    /// unless its bytes change; one a main frame does not reference is evicted and re-uploads when it
    /// returns. A probe capture adds entries but evicts none. `RefCell` because the
    /// render entry points are `&self` (the engine holds the renderer behind a shared borrow) yet the
    /// cache is mutated per frame; the renderer is sim-thread-owned, so the borrow is never contended.
    texture_cache: RefCell<HashMap<(u64, bool), GpuTexture>>,
    /// Uploaded asset meshes, keyed on their content hash ([`MeshData::hash`]) — the exact same
    /// upload-on-miss / reference-retain-evict policy as [`Renderer::texture_cache`], for the second
    /// asset kind. One cache policy, textures and meshes both honoring `scene.rs`'s documented hash key.
    mesh_asset_cache: RefCell<HashMap<u64, MeshAssetGpu>>,
    /// Finished ribbon chunks' sample buffers and segment counts, by chunk id.
    ribbon_cache: RefCell<HashMap<u64, (wgpu::Buffer, u32)>>,
    /// The GPU cull's object-space box table ([`crate::cull::bounds_table`]), keyed by the content
    /// hashes of `scene.mesh_assets` in order: rebuilt only when the asset list changes.
    cull_bounds_table: RefCell<Option<(Vec<u64>, wgpu::Buffer)>>,
    /// The scene's statics kept on the GPU between frames, keyed by `scene.statics.key`; dropped by a
    /// main frame whose scene has none.
    static_gpu: RefCell<Option<StaticGpu>>,
    /// The main frame's bone palette, packed mesh instances and cull items, rewritten in place each
    /// main frame; a derived frame (`CacheEviction::Keep`) allocates its own.
    frame_palette: ReusedBuffer,
    frame_instances: ReusedBuffer,
    frame_cull_items: ReusedBuffer,
    /// What the last frame's static update did, for tests.
    last_static_update: Cell<StaticUpdate>,
    /// Uploaded mesh material maps, keyed on `(`[`TextureImage::hash`]`, sRGB)` — the same
    /// upload-on-miss / retain-referenced-evict policy as [`Renderer::texture_cache`], with the colour
    /// space in the key so one PNG bound as sRGB by one material and linear by another cannot alias
    /// (`Plan/textured-pbr.md` G6). Separate from the sprite cache because these textures differ in
    /// three ways: a full mip chain, a format that follows the map's role, and no premultiply.
    mesh_texture_cache: RefCell<HashMap<MeshTextureKey, GpuTexture>>,
    /// Cumulative cache-miss uploads of the three caches above ([`Renderer::uploads`]).
    uploads: Cell<GpuUploads>,
    /// The blit chain that fills a freshly uploaded material map's mip levels (`mipgen.rs`); a dev
    /// reload of `blit.wgsl` rebuilds it.
    mipgen: MipGen,
    /// One sampler per glTF wrap mode, all trilinear at [`MATERIAL_ANISOTROPY`]; a material group takes
    /// the one its maps authored. Three fixed samplers rather than one per material, because the wrap
    /// mode is the only thing that varies.
    material_sampler_repeat: wgpu::Sampler,
    material_sampler_clamp: wgpu::Sampler,
    material_sampler_mirror: wgpu::Sampler,
    /// The 1×1 stand-ins a material group's unset slots bind.
    material_defaults: MaterialDefaults,
    /// The group-4 bind group the procedural primitives draw with: every slot a default, `flags` zero,
    /// so the shader takes the untextured arithmetic. Built once — a primitive has no material document
    /// to carry maps.
    default_material_bg: wgpu::BindGroup,
    /// Dev-only hot-reload overlays (Plan/shader-bindgen.md decision 16). A reloaded shader
    /// *body* or shared *snippet* is stored here; [`Renderer::compose`] reads overlay-or-builtin for
    /// every part, so a later reload of a different part composes against the already-reloaded ones.
    /// Empty in every shipping/test/golden path — those never call [`Renderer::reload_shader`], so
    /// their pixels stay exactly the compiled-in shaders'.
    shader_body_overrides: HashMap<ShaderId, String>,
    snippet_overrides: HashMap<Snippet, String>,
    /// The reloaded `ibl.wgsl` body, which [`Renderer::compose_ibl`] reads like the overlays above.
    ibl_body_override: Option<String>,
    /// Image-based lighting: the prefilter compute pipelines, the BRDF LUT, the 1×1 fallback cube,
    /// and the content-hash-keyed prefilter cache. A dev reload of `ibl.wgsl` replaces it whole.
    /// Consulted once per frame in [`Renderer::prepare_frame`] to resolve the mesh pass's group-3
    /// env inputs.
    ibl: Ibl,
    /// The physical atmosphere's tables, built the first frame the atmosphere sky is drawn and kept.
    atmosphere: std::cell::OnceCell<Atmosphere>,
    /// What a march binds in the tables' place under the gradient sky.
    no_atmosphere: std::cell::OnceCell<Atmosphere>,
    /// The CPU sky behind the computed gradient, the clouds' colour and the stars' fade, built the
    /// first frame that needs one.
    air_sky: std::cell::OnceCell<AirSky>,
    /// The last [`Renderer::air_colours`], with the bits of the sun height they are for.
    air_colours: Cell<Option<(u32, AirLight)>>,
    /// The marched clouds' baked textures and group 2, built the first frame a scene asks for a march
    /// and kept.
    cloud_march: std::cell::OnceCell<CloudSlab>,
    /// Whether the cloud march skips the texels geometry covers. Off only under a test that
    /// proves the skip changes no pixel.
    cloud_skip: bool,
    /// The reflection probes' captures: resolved at the top of [`Renderer::prepare_frame`], bound by
    /// nothing yet.
    pub(crate) probes: Probes,
    /// [`Renderer::capture_code_key`]'s memo, cleared by a shader or snippet reload.
    capture_code_key: Cell<Option<u64>>,
    /// The voxelizer's grid, uploaded to a pair of inert 3D textures and content-hash-cached
    /// (`voxel_bake.rs`, the `ibl` shape minus the binding). Consulted once per frame in
    /// [`Renderer::prepare_frame`] beside `ibl`; nothing downstream reads its output.
    voxel_bake: VoxelBake,
    /// The sky-visibility bake: the compute pipeline, the 1×1×1 fallback volume, and the
    /// grid-hash-keyed probe cache (`gi_bake.rs`, again the `ibl` shape). Resolved once per frame in
    /// [`Renderer::prepare_frame`] right after `voxel_bake`, whose occupancy texture it traces.
    gi_bake: GiBake,
    /// The probe relight kernel: the irradiance E at a capture point (baked with a probe) and at the
    /// ranked probes' centres (live, every frame) (`probe_relight.rs`).
    probe_relight: crate::probe_relight::ProbeRelight,
    /// The metered-exposure kernel and the 1x1 table an unmetered frame binds to `composite`
    /// (`exposure_meter.rs`).
    exposure_meter: crate::exposure_meter::ExposureMeter,
    cull_pipelines: CullPipelines,
    /// Whether the frame culls on the GPU ([`set_frustum_culling`](Renderer::set_frustum_culling)).
    frustum_culling: bool,
    /// Test hook: behave as a device without `INDIRECT_FIRST_INSTANCE`.
    force_level_zero: bool,
    /// The dynamic-light injection: the compute pipeline the frame graph's one compute pass
    /// dispatches, and the 1×1×1 fallback volume every frame without that pass binds
    /// (`gi_inject.rs`). Its per-frame uploads are built in [`Renderer::prepare_frame`]; the volume
    /// it writes is the graph's, because it holds no history.
    gi_inject: GiInject,
    /// Which optional effects this machine renders, ANDed into every scene's [`PostChain`] — so a
    /// disabled effect costs no passes at all rather than yielding a weaker result. A host sets it
    /// ([`set_quality`](Renderer::set_quality)); a renderer that is never told stays at
    /// [`Quality::FULL`], which is why the golden and testkit paths — they construct the renderer
    /// directly — render exactly what they always rendered.
    quality: Quality,
    /// How hard each of those effects works — the loop bounds the `ssao`, `shafts` and `dof` passes
    /// upload in their own uniforms. Set alongside [`Renderer::quality`] by the same host call, so a
    /// machine's toggles and its counts can never describe two different settings; a renderer that
    /// is never told stays at [`QualityParams::FULL`].
    quality_params: QualityParams,
    /// The anti-aliasing every frame applies after `composite`; [`AntiAliasing::Off`] until a host
    /// calls [`set_anti_aliasing`](Renderer::set_anti_aliasing). A client setting like the quality,
    /// kept out of [`Quality`] because no machine preset masks it.
    anti_aliasing: AntiAliasing,
    /// The player's brightness in EV, added to the exposure compensation; `0.0` until a host calls
    /// [`set_brightness`](Renderer::set_brightness).
    brightness: f32,
    /// The SMAA lookup tables, uploaded the first time `Smaa` is selected and kept after.
    smaa_luts: Option<SmaaLuts>,
    /// **Test-only.** Which cluster table [`crate::cluster::build_lights`] builds for the next frame
    /// — the seam the conformance oracle needs to render one scene through this exact pipeline both
    /// culled and degenerate (`Plan/clustered-forward.md` decision 7). It does not exist outside
    /// `cfg(test)`: the degenerate build is an oracle, never a shipping mode. `Cell` because the
    /// render entry points take `&self`.
    #[cfg(test)]
    cluster_build: std::cell::Cell<ClusterBuild>,
    /// **Test-only.** Replaces the fitted sun cascades of the next frame when `Some`, so a test can
    /// draw and sample a hand-built cascade. It does not exist outside `cfg(test)`.
    #[cfg(test)]
    sun_cascade_override: std::cell::Cell<Option<SunCascades>>,
    /// **Test-only.** Which box the cull keeps each cascade's casters with ([`CascadeCull`]).
    #[cfg(test)]
    cascade_cull: std::cell::Cell<CascadeCull>,
    /// The shadow views the last prepared main frame asked of the cull beyond its capacity
    /// ([`cull_over_cap_views`](Renderer::cull_over_cap_views)); `Cell` because the render entry
    /// points take `&self`.
    cull_over_cap: std::cell::Cell<u32>,
    /// The cull's counts readback ring, while armed ([`set_cull_stats`](Renderer::set_cull_stats)).
    cull_stats: std::cell::RefCell<Option<CullStatsRing>>,
    /// Whether a timed frame records each sun cascade as its own timed pass
    /// ([`set_split_sun_cascades`](Renderer::set_split_sun_cascades)).
    split_sun_cascades: std::cell::Cell<bool>,
    /// The metered exposure's verdict readback ring, while armed
    /// ([`set_meter_readback`](Renderer::set_meter_readback)).
    meter_readback: std::cell::RefCell<Option<MeterRing>>,
}

/// **Test-only.** Which box the cull keeps each cascade's casters with.
#[cfg(test)]
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum CascadeCull {
    /// The caster box: what the frame draws with.
    CasterBox,
    /// The drawn box (`light_space`): the untightened reference the caster box's byte-identity is
    /// proven against.
    Drawn,
    /// The box the on-screen fragments alone would give, no lookup pad: a reader outside it loses
    /// casters, so a pad is needed exactly when this frame's bytes differ from [`Drawn`](Self::Drawn)'s.
    FragmentOnly,
}

impl Renderer {
    /// The boxes the cull keeps the sun's casters with, in the order the shadow passes address them.
    #[cfg(not(test))]
    fn cascade_cull_spaces(&self, _scene: &RenderScene, fit: &SunCascades) -> Vec<Mat4> {
        fit.cascades[..fit.count as usize]
            .iter()
            .map(|cascade| cascade.caster_space)
            .collect()
    }

    #[cfg(test)]
    fn cascade_cull_spaces(&self, scene: &RenderScene, fit: &SunCascades) -> Vec<Mat4> {
        let cascades = &fit.cascades[..fit.count as usize];
        match self.cascade_cull.get() {
            CascadeCull::CasterBox => cascades.iter().map(|c| c.caster_space).collect(),
            CascadeCull::Drawn => cascades.iter().map(|c| c.light_space).collect(),
            CascadeCull::FragmentOnly => crate::sun_cascade::fragment_only_caster_spaces(
                scene,
                fit,
                self.quality_params.shadow_map_size,
            ),
        }
    }
}

impl Renderer {
    /// Requests a headless GPU and builds every pipeline, mesh buffer, and the font atlas.
    ///
    /// # Errors
    /// `L2003`/`L2004` if no GPU adapter or device is available (same as
    /// [`Gpu::request`](ludion_render_graph::Gpu::request)).
    pub fn new() -> Result<Renderer, Diagnostic> {
        Renderer::from_gpu(Gpu::request()?)
    }

    /// The cumulative [`GpuUploads`] of this renderer. Rendering the same scene twice adds
    /// nothing the second time.
    ///
    /// ```no_run
    /// # use ludion_renderer::{FrameSize, RenderScene, Renderer};
    /// # fn demo(scene: &RenderScene) -> Result<(), ludion_core::diagnostics::Diagnostic> {
    /// let renderer = Renderer::new()?;
    /// renderer.render(scene, FrameSize::native(64, 64))?;
    /// let first = renderer.uploads();
    /// renderer.render(scene, FrameSize::native(64, 64))?;
    /// assert_eq!(renderer.uploads(), first);
    /// # Ok(()) }
    /// ```
    pub fn uploads(&self) -> GpuUploads {
        self.uploads.get()
    }

    /// The meshes and LOD levels held that are over a buffer limit, each drawn as nothing, sorted.
    /// Read it after a render; empty when nothing is refused. A host that builds its own scenes has
    /// to ask, since the frame succeeds.
    ///
    /// ```no_run
    /// # use ludion_renderer::{FrameSize, RenderScene, Renderer};
    /// # fn demo(scene: &RenderScene) -> Result<(), ludion_core::diagnostics::Diagnostic> {
    /// let renderer = Renderer::new()?;
    /// renderer.render(scene, FrameSize::native(64, 64))?;
    /// for refused in renderer.refused_meshes() {
    ///     eprintln!("{}", refused.diagnostic());
    /// }
    /// # Ok(()) }
    /// ```
    pub fn refused_meshes(&self) -> Vec<RefusedMesh> {
        let cache = self.mesh_asset_cache.borrow();
        let mut refused: Vec<RefusedMesh> = cache
            .iter()
            .flat_map(|(&hash, asset)| {
                std::iter::once(asset)
                    .chain(&asset.levels)
                    .enumerate()
                    .filter_map(move |(level, upload)| {
                        upload.refused.map(|(vertices, indices)| RefusedMesh {
                            hash,
                            level,
                            vertices,
                            indices,
                        })
                    })
            })
            .collect();
        refused.sort_unstable();
        refused
    }

    /// Builds every pipeline, mesh buffer, and the font atlas on a GPU the caller already has —
    /// the surface-chosen context from
    /// [`Gpu::request_for_surface`](ludion_render_graph::Gpu::request_for_surface), which must be
    /// the *same* device the window's present target was built on. [`new`](Renderer::new) is this
    /// over a headless [`Gpu::request`](ludion_render_graph::Gpu::request); nothing else differs, so
    /// a windowed host renders through the identical pipelines.
    ///
    /// # Errors
    /// Currently never — the signature carries the same failure shape as
    /// [`new`](Renderer::new) so the two construction paths stay interchangeable.
    pub fn from_gpu(gpu: Gpu) -> Result<Renderer, Diagnostic> {
        let device = gpu.device();

        let layouts = Layouts::new(device);

        // Every pipeline is built through the one `build_pipeline` seam the dev shader reload also
        // uses (Plan/shader-bindgen.md), from the shader's compiled-in composed source (its
        // shared snippets + body) — the overlay maps are empty here, so this matches what the reload
        // path composes from builtins.
        // Collected on the heap: boxing an array would build it on the stack first.
        let pipelines: Box<[ShaderPipelines; SHADER_COUNT]> = (0..SHADER_COUNT)
            .map(|slot| {
                let id = SHADERS[slot].id;
                build_pipeline(device, id, &builtin_composed(id), &layouts)
            })
            .collect::<Vec<_>>()
            .into_boxed_slice()
            .try_into()
            .ok()
            .expect("one pipeline set per shader");

        let linear_sampler = sampler(device, wgpu::FilterMode::Linear);
        let terrain = RefCell::new(TerrainGpu::new(device));
        let nearest_sampler = sampler(device, wgpu::FilterMode::Nearest);
        let comparison_sampler = comparison_sampler(device);
        let fallback_shadow = depth_1x1(device);
        let fallback_receivers = receivers_1x1(device);
        let fallback_hdr = hdr_1x1(device);
        let fallback_lut = lut_1x1(device);
        let fallback_particle_view = init_buffer(
            device,
            wgpu::BufferUsages::UNIFORM,
            bytemuck::bytes_of(&ParticleView::zeroed()),
        );
        let fallback_probe_cubes = crate::probe_shade::fallback_cubes(device);
        let fallback_probe_list = init_buffer(
            device,
            wgpu::BufferUsages::UNIFORM,
            bytemuck::bytes_of(&shader_gen::ProbeList::zeroed()),
        );
        let fallback_probe_mask = init_buffer(device, wgpu::BufferUsages::STORAGE, &[0u8; 4]);

        let meshes = [
            mesh_buffer(device, MeshShape::Cube),
            mesh_buffer(device, MeshShape::Plane),
            mesh_buffer(device, MeshShape::Sphere),
        ];

        let white = upload_texture(&gpu, 1, 1, &[255, 255, 255, 255]);
        let (aw, ah, atlas_rgba) =
            ludion_assets::decode_png(ludion_font::EMBEDDED_PNG, "default.png")
                .expect("the embedded font atlas PNG decodes");
        let atlas = upload_texture(&gpu, aw, ah, &atlas_rgba);

        // The per-draw material group's fixed half: its three samplers, the 1×1 defaults, and the
        // all-defaults group every procedural primitive binds.
        let material_sampler_repeat = material_sampler(device, wgpu::AddressMode::Repeat);
        let material_sampler_clamp = material_sampler(device, wgpu::AddressMode::ClampToEdge);
        let material_sampler_mirror = material_sampler(device, wgpu::AddressMode::MirrorRepeat);
        let material_defaults = MaterialDefaults {
            white_linear: upload_texture_in(
                &gpu,
                1,
                1,
                &[255, 255, 255, 255],
                wgpu::TextureFormat::Rgba8Unorm,
                1,
            ),
            flat_normal: upload_texture_in(
                &gpu,
                1,
                1,
                &[128, 128, 255, 255],
                wgpu::TextureFormat::Rgba8Unorm,
                1,
            ),
            black_srgb: upload_texture_in(
                &gpu,
                1,
                1,
                &[0, 0, 0, 255],
                wgpu::TextureFormat::Rgba8UnormSrgb,
                1,
            ),
        };
        let default_material_bg = material_bind_group(
            device,
            layouts.get(LayoutId::MeshMaterial),
            default_material_views(&white, &material_defaults),
            &material_sampler_repeat,
            UNTEXTURED_MATERIAL,
        );

        // The mip-chain blit reuses `blit.wgsl` — the renderer's passthrough copy — against the
        // generated layout that shader declares, so mip generation adds no WGSL of its own.
        let mipgen = MipGen::new(
            device,
            layouts.get(LayoutId::Src),
            &builtin_composed(ShaderId::Blit),
        );

        // IBL prefilter pipelines + the once-computed BRDF LUT + the fallback cube (built before the
        // renderer takes ownership of `gpu`).
        let ibl = Ibl::new(&gpu);
        let voxel_bake = VoxelBake::new();
        let gi_bake = GiBake::new(&gpu);
        let probe_relight = crate::probe_relight::ProbeRelight::new(&gpu);
        let exposure_meter = crate::exposure_meter::ExposureMeter::new(&gpu);
        let cull_pipelines = CullPipelines::new(gpu.device());
        let gi_inject = GiInject::new(&gpu);

        let renderer = Renderer {
            gpu,
            layouts,
            pipelines,
            linear_sampler,
            terrain,
            nearest_sampler,
            comparison_sampler,
            fallback_shadow,
            fallback_receivers,
            fallback_hdr,
            fallback_lut,
            lut_cache: RefCell::new(None),
            scratch_depth_cache: RefCell::new(None),
            soft_depth_cache: RefCell::new(None),
            fallback_particle_view,
            fallback_probe_cubes,
            fallback_probe_list,
            fallback_probe_mask,
            meshes,
            white,
            atlas,
            texture_cache: RefCell::new(HashMap::new()),
            mesh_asset_cache: RefCell::new(HashMap::new()),
            ribbon_cache: RefCell::new(HashMap::new()),
            cull_bounds_table: RefCell::new(None),
            static_gpu: RefCell::new(None),
            frame_palette: ReusedBuffer::new("bone palette", wgpu::BufferUsages::STORAGE),
            frame_instances: ReusedBuffer::new(
                "ludion frame buffer",
                wgpu::BufferUsages::VERTEX
                    | wgpu::BufferUsages::STORAGE
                    | wgpu::BufferUsages::COPY_DST,
            ),
            frame_cull_items: ReusedBuffer::new(
                "cull items",
                wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            ),
            last_static_update: Cell::new(StaticUpdate::Quiet),
            mesh_texture_cache: RefCell::new(HashMap::new()),
            uploads: Cell::new(GpuUploads::default()),
            mipgen,
            material_sampler_repeat,
            material_sampler_clamp,
            material_sampler_mirror,
            material_defaults,
            default_material_bg,
            shader_body_overrides: HashMap::new(),
            snippet_overrides: HashMap::new(),
            ibl_body_override: None,
            ibl,
            atmosphere: std::cell::OnceCell::new(),
            no_atmosphere: std::cell::OnceCell::new(),
            air_sky: std::cell::OnceCell::new(),
            air_colours: Cell::new(None),
            cloud_march: std::cell::OnceCell::new(),
            cloud_skip: true,
            probes: Probes::new(),
            capture_code_key: Cell::new(None),
            voxel_bake,
            gi_bake,
            probe_relight,
            exposure_meter,
            cull_pipelines,
            frustum_culling: true,
            force_level_zero: false,
            gi_inject,
            quality: Quality::FULL,
            quality_params: QualityParams::FULL,
            anti_aliasing: AntiAliasing::Off,
            brightness: 0.0,
            smaa_luts: None,
            #[cfg(test)]
            cluster_build: std::cell::Cell::new(ClusterBuild::Culled),
            #[cfg(test)]
            sun_cascade_override: std::cell::Cell::new(None),
            #[cfg(test)]
            cascade_cull: std::cell::Cell::new(CascadeCull::CasterBox),
            cull_over_cap: std::cell::Cell::new(0),
            cull_stats: std::cell::RefCell::new(None),
            split_sun_cascades: std::cell::Cell::new(false),
            meter_readback: std::cell::RefCell::new(None),
        };
        Ok(renderer)
    }

    /// What the sky and the march bind for the atmosphere: its tables, or without the atmosphere sky
    /// the placeholders.
    fn atmosphere_binding(&self, atmosphere: bool) -> Option<&Atmosphere> {
        if atmosphere {
            self.atmosphere.get()
        } else {
            self.no_atmosphere.get()
        }
    }

    /// Whether the march draws `scene`'s cloud layer, if its sky is drawn. A machine whose quality
    /// turns the slab off draws every layer flat, and a camera at or above the slab's altitude sees
    /// none of it, so it is not marched.
    fn sky_march(&self, scene: &RenderScene) -> bool {
        scene.clouds.is_some_and(|clouds| {
            clouds.mode == crate::clouds::CloudMode::Slab
                && self.quality.cloud_slab
                && scene.camera.position.y < clouds.altitude
        })
    }

    /// The march parameters the layer draws with; the step counts follow the quality tier.
    fn slab_march(&self) -> SlabMarch {
        SlabMarch {
            steps: self.quality_params.cloud_steps,
            light_steps: self.quality_params.cloud_light_steps,
            ..SlabMarch::default()
        }
    }

    /// The physical atmosphere's tables, built on first use.
    pub(crate) fn atmosphere_tables(&self) -> &Atmosphere {
        self.atmosphere
            .get_or_init(|| Atmosphere::new(&self.gpu, self.layouts.get(LayoutId::AtmosphereLuts)))
    }

    /// The sky a frame of `scene` draws. Under `Quality::atmosphere` off an atmosphere scene is
    /// drawn as the gradient whose colours follow its sun, and everything that reads the sky reads
    /// those. Under an atmosphere sky of either quality the clouds, the haze under them, the stars
    /// and the nebula follow the sun.
    fn frame_sky(&self, scene: &RenderScene) -> FrameSky {
        let mut frame = FrameSky {
            mode: scene.sky,
            environment: scene.environment,
            from_air: false,
            clouds: scene.clouds,
            stars: scene.stars,
            nebula: scene.nebula,
            post: scene.post.unwrap_or_default(),
        };
        let (SkyMode::Atmosphere { sun }, Some(light), Some(env)) =
            (scene.sky, &scene.sun, scene.environment)
        else {
            return frame;
        };
        let clouds = scene.clouds.filter(|c| c.cover > 0.0);
        let layers = clouds.is_some() || scene.stars.is_some() || scene.nebula.is_some();
        if self.quality.atmosphere && !layers {
            return frame;
        }
        let to_sun_y = -light.direction.y;
        let air = self.air_colours(to_sun_y);
        let night = air::night(to_sun_y);
        if !self.quality.atmosphere {
            let lit = |air: [f32; 3], authored: [f32; 3]| {
                std::array::from_fn(|c| air[c] * sun[c] + authored[c] * night)
            };
            frame.mode = SkyMode::Gradient;
            frame.environment = Some(EnvironmentData {
                sky_zenith: lit(air.sky.zenith, env.sky_zenith),
                sky_horizon: lit(air.sky.horizon, env.sky_horizon),
                sky_ground: lit(air.sky.ground, env.sky_ground),
                ..env
            });
            frame.from_air = true;
        }
        if let Some(clouds) = clouds {
            let color = live_cloud_colour(clouds.color, air.clouds, &env, night);
            frame.clouds = Some(CloudData { color, ..clouds });
            // The sky draws the layer only from under it.
            if scene.camera.position.y < clouds.altitude {
                frame.post = haze_under_clouds(frame.post, clouds.cover, color);
            }
        }
        let zenith = std::array::from_fn(|c| air.sky.zenith[c] * sun[c]);
        frame.stars = scene.stars.and_then(|s| faded_stars(s, zenith));
        frame.nebula = scene.nebula.and_then(|n| faded_nebula(n, zenith));
        frame
    }

    /// The air's light for a sun of colour 1 at height `to_sun_y`, computed once per height.
    fn air_colours(&self, to_sun_y: f32) -> AirLight {
        let key = to_sun_y.to_bits();
        if let Some((held, light)) = self.air_colours.get()
            && held == key
        {
            return light;
        }
        let sky = self.air_sky.get_or_init(|| AirSky::new(&Air::EARTH));
        let light = sky.light(to_sun_y);
        self.air_colours.set(Some((key, light)));
        light
    }

    /// The sky-view table for this frame's sun and altitude, filled when the atmosphere's sky is drawn
    /// or has a share of a fog, and `None` otherwise.
    fn resolve_sky_view(&self, scene: &RenderScene, sky: &FrameSky) -> Option<Haze> {
        let (SkyMode::Atmosphere { sun }, Some(light)) = (sky.mode, &scene.sun) else {
            return None;
        };
        if sky.environment.is_none() || (scene.background.is_some() && !sky_shares_fog(scene)) {
            return None;
        }
        let table = self.atmosphere_tables().sky_view()?;
        let to_sun = -light.direction;
        let altitude = scene.camera.position.y + scene.origin.y;
        let horizon = table.resolve(&self.gpu, to_sun.y, altitude, &Air::EARTH);
        Some(Haze {
            view: table.view().clone(),
            sun,
            to_sun,
            horizon,
        })
    }

    /// Builds what a sky drawn with `march` binds, once: the atmosphere's tables under the atmosphere
    /// sky (`sky_is_atmosphere`), else a march's placeholders for them, and the march's baked textures.
    fn ensure_sky_resources(&self, march: bool, sky_is_atmosphere: bool) {
        if !march && !sky_is_atmosphere {
            return;
        }
        let layout = self.layouts.get(LayoutId::AtmosphereLuts);
        let atmosphere = if sky_is_atmosphere {
            self.atmosphere_tables()
        } else {
            self.no_atmosphere
                .get_or_init(|| Atmosphere::placeholder(&self.gpu, layout))
        };
        if march {
            let layout = self.layouts.get(LayoutId::CloudSlab);
            let slab = self
                .cloud_march
                .get_or_init(|| CloudSlab::new(&self.gpu, self.slab_march()));
            slab.bind_group(&self.gpu, layout, atmosphere.ambient(), sky_is_atmosphere);
        }
    }

    /// Dev-only shader hot reload (`Plan/shader-bindgen.md` decisions 10–11, 16): rebuild everything
    /// `key` is compiled into from `source`. `key` is the file's path inside the shader directory
    /// (`mesh.wgsl`, `snippets/camera.wgsl`; see [`crate::check_shader_reload`] for what is
    /// reloadable). A shader **body** rebuilds its pipeline; a shared **snippet** every pipeline that
    /// composes it; `blit.wgsl` and its snippets also the mip-chain blit, and `ibl.wgsl` and its
    /// snippets the IBL (LUT recomputed, sky cubes re-prefiltered next frame). The whole reload is
    /// transactional: if the WGSL fails naga validation, or any rebuilt pipeline is rejected, nothing
    /// is applied. On success returns the reloaded source's content hash (for the `asset.reloaded`
    /// event).
    ///
    /// A host reaches this solely under its dev flag — the shipping/test/golden/`ludion render`
    /// paths never call it, so their pixels stay exactly the compiled-in shaders'. Render-side only:
    /// nothing here touches sim state, the `WorldHash`, or a snapshot.
    ///
    /// # Errors
    /// `L2009` if `key` is not a reloadable shader, if the WGSL fails to parse/validate, or if a
    /// rebuilt pipeline is rejected.
    pub fn reload_shader(&mut self, key: &str, source: String) -> Result<u64, Diagnostic> {
        match classify(key)? {
            ReloadTarget::Body(id) => self.reload_body(id, source),
            ReloadTarget::Snippet(snippet) => self.reload_snippet(snippet, source),
            ReloadTarget::IblBody => self.reload_ibl_body(source),
        }
    }

    /// Reloads one shader *body* (`Plan/shader-bindgen.md`): recompose it against the current
    /// snippet overlays, validate + rebuild its single dependent pipeline (and the mip blit, for
    /// `blit.wgsl`), and commit only if all succeed. Returns the reloaded body's content hash.
    fn reload_body(&mut self, id: ShaderId, source: String) -> Result<u64, Diagnostic> {
        let composed = self.compose(id, Some(&source));
        let rebuilt = self.validate_and_build(id, &composed)?;
        let mipgen = self.rebuilt_mipgen(id, &composed)?;
        let hash = ludion_assets::content_hash(source.as_bytes());
        self.shader_body_overrides.insert(id, source);
        self.set_pipeline(id, rebuilt);
        self.commit_helpers(None, mipgen);
        Ok(hash)
    }

    /// Reloads one shared *snippet* (`Plan/shader-bindgen.md` decision 16): a snippet edit changes the
    /// composed source of **every** dependent, so all of them are recomposed, validated, and rebuilt —
    /// **transactionally**. Each rebuild goes into a temporary; on the first failure the whole reload
    /// aborts with everything live untouched and the snippet overlay unchanged (no half-applied
    /// edit). Only when every dependent rebuilds cleanly are they all swapped in and the overlay
    /// committed. Returns the reloaded snippet's hash.
    fn reload_snippet(&mut self, snippet: Snippet, source: String) -> Result<u64, Diagnostic> {
        let mut rebuilt: Vec<(ShaderId, ShaderPipelines)> = Vec::new();
        let mut mipgen = None;
        for id in ShaderId::all() {
            if !id.snippets().contains(&snippet) {
                continue;
            }
            // Compose this dependent with the *candidate* snippet source (and current body overlays).
            let composed = self.compose_with_snippet(id, snippet, &source);
            rebuilt.push((id, self.validate_and_build(id, &composed)?));
            mipgen = mipgen.or(self.rebuilt_mipgen(id, &composed)?);
        }
        let ibl = if ComputeShader::Ibl.snippets().contains(&snippet) {
            let composed = self.compose_ibl(None, Some((snippet, &source)));
            Some(build_ibl(&self.gpu, &composed)?)
        } else {
            None
        };

        let hash = ludion_assets::content_hash(source.as_bytes());
        self.snippet_overrides.insert(snippet, source);
        for (id, pipeline) in rebuilt {
            self.set_pipeline(id, pipeline);
        }
        self.commit_helpers(ibl, mipgen);
        Ok(hash)
    }

    /// Reloads the `ibl.wgsl` body: a new [`Ibl`] (pipelines, LUT) or nothing changes.
    fn reload_ibl_body(&mut self, source: String) -> Result<u64, Diagnostic> {
        let composed = self.compose_ibl(Some(&source), None);
        let ibl = build_ibl(&self.gpu, &composed)?;
        let hash = ludion_assets::content_hash(source.as_bytes());
        self.ibl_body_override = Some(source);
        self.commit_helpers(Some(ibl), None);
        Ok(hash)
    }

    /// The mip blit rebuilt from `composed` when `id` is `blit.wgsl`, the one shader it shares.
    fn rebuilt_mipgen(&self, id: ShaderId, composed: &str) -> Result<Option<MipGen>, Diagnostic> {
        if id != ShaderId::Blit {
            return Ok(None);
        }
        let layout = self.layouts.get(LayoutId::Src);
        build_mipgen(&self.gpu, layout, composed).map(Some)
    }

    /// Installs the helpers a successful reload rebuilt and drops the memo of the shader code a probe
    /// capture keys on.
    fn commit_helpers(&mut self, ibl: Option<Ibl>, mipgen: Option<MipGen>) {
        if let Some(ibl) = ibl {
            self.ibl = ibl;
        }
        if let Some(mipgen) = mipgen {
            self.mipgen = mipgen;
        }
        self.capture_code_key.set(None);
    }

    /// Validates `composed` with naga, then builds `id`'s pipeline under a wgpu validation error scope,
    /// returning the new pipeline or an `L2009` (keep-last-good). Shared by the body and snippet reload
    /// paths so both keep identical validate-then-scope semantics.
    fn validate_and_build(
        &self,
        id: ShaderId,
        composed: &str,
    ) -> Result<ShaderPipelines, Diagnostic> {
        // 1. naga validation first — the exact front-end + validator `create_shader_module` runs — so a
        //    syntax/type error becomes a readable diagnostic and never reaches wgpu.
        validate_wgsl(id.file_name(), composed)?;
        // 2. Rebuild under a wgpu validation error scope. A WGSL that parses but changes a binding shape
        //    passes naga yet fails pipeline creation against the size-pinned BGLs; the scope catches
        //    that instead of the default uncaptured-error panic, so the caller keeps the last good
        //    pipeline. The new pipeline is a temporary until the caller commits it.
        let device = self.gpu.device();
        let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let rebuilt = build_pipeline(device, id, composed, &self.layouts);
        if let Some(far) = &rebuilt.terrain_far {
            far.prime(device);
        }
        if let Some(twins) = &rebuilt.cascade_view {
            twins.prime(device);
        }
        if let Some(error) = pollster::block_on(scope.pop()) {
            return Err(pipeline_incompatible(id.file_name(), error));
        }
        Ok(rebuilt)
    }

    /// The composed source `id`'s pipeline compiles: its shared snippets (overlay-or-builtin, in the
    /// declared order) then its body (`body_override`, or the body overlay, or the builtin), joined by
    /// `\n` — exactly what the bindgen registry composes and `create_shader_module` sees.
    fn compose(&self, id: ShaderId, body_override: Option<&str>) -> String {
        self.compose_parts(id, body_override, None)
    }

    /// [`compose`](Renderer::compose) with `snippet` forced to `snippet_source` (the candidate edit),
    /// for the transactional snippet reload.
    fn compose_with_snippet(&self, id: ShaderId, snippet: Snippet, snippet_source: &str) -> String {
        self.compose_parts(id, None, Some((snippet, snippet_source)))
    }

    fn compose_parts(
        &self,
        id: ShaderId,
        body_override: Option<&str>,
        snippet_override: Option<(Snippet, &str)>,
    ) -> String {
        let body = body_override.unwrap_or_else(|| {
            self.shader_body_overrides
                .get(&id)
                .map_or_else(|| id.body_source(), String::as_str)
        });
        self.join_overlaid(id.snippets(), body, snippet_override)
    }

    /// The composed `ibl.wgsl`, as [`compose_parts`](Renderer::compose_parts) composes a render
    /// shader: the live overlays, with `body_override` or `snippet_override` standing in for a
    /// candidate edit.
    fn compose_ibl(
        &self,
        body_override: Option<&str>,
        snippet_override: Option<(Snippet, &str)>,
    ) -> String {
        let body = body_override
            .or(self.ibl_body_override.as_deref())
            .unwrap_or_else(|| ComputeShader::Ibl.body_source());
        self.join_overlaid(ComputeShader::Ibl.snippets(), body, snippet_override)
    }

    /// `snippets` (a forced candidate, else the overlay, else the builtin) then `body`, joined by `\n`.
    fn join_overlaid(
        &self,
        snippets: &[Snippet],
        body: &str,
        snippet_override: Option<(Snippet, &str)>,
    ) -> String {
        let mut parts: Vec<&str> = Vec::with_capacity(snippets.len() + 1);
        for &snippet in snippets {
            let src = match snippet_override {
                Some((forced, source)) if forced == snippet => source,
                _ => self
                    .snippet_overrides
                    .get(&snippet)
                    .map_or_else(|| snippet.builtin_source(), String::as_str),
            };
            parts.push(src);
        }
        parts.push(body);
        parts.join("\n")
    }

    /// The live pipeline shader `id` feeds.
    fn pipeline(&self, id: ShaderId) -> &wgpu::RenderPipeline {
        &self.pipelines[id as usize].main
    }

    /// A mesh-geometry shader's pipeline for `variant`: winding-reversed for a reflection
    /// ([`mesh_batch::is_mirrored`]), cull-none for a double-sided mesh.
    fn variant_pipeline(&self, id: ShaderId, variant: MeshVariant) -> &wgpu::RenderPipeline {
        let variants = self.pipelines[id as usize]
            .variants
            .as_ref()
            .unwrap_or_else(|| panic!("{} has no mesh pipeline variants", id.label()));
        &variants[variant.index()]
    }

    /// The mesh shader's viewmodel twin for `variant`, the pipeline a gun draw records with: the
    /// medium-mask twin when the scene pass writes `scene_medium`.
    fn viewmodel_pipeline(&self, variant: MeshVariant, medium: bool) -> &wgpu::RenderPipeline {
        self.pipelines[ShaderId::Mesh as usize]
            .viewmodel
            .as_ref()
            .expect("the mesh shader has viewmodel twins")
            .get(variant, medium)
    }

    /// The mesh shader's `sun_cascades` debug-view twin for `variant`, built on the view's first frame:
    /// the gun's when `viewmodel`, the medium-mask one when `medium`.
    fn cascade_view_pipeline(
        &self,
        variant: MeshVariant,
        viewmodel: bool,
        medium: bool,
    ) -> &wgpu::RenderPipeline {
        self.pipelines[ShaderId::Mesh as usize]
            .cascade_view
            .as_ref()
            .expect("the mesh shader has cascade-view twins")
            .get(self.gpu.device(), variant, viewmodel, medium)
    }

    /// The mesh shader's clear-coat twin for `variant`, built on the first coated frame: the gun's when
    /// `viewmodel`, the medium-mask one when `medium`.
    fn coated_pipeline(
        &self,
        variant: MeshVariant,
        viewmodel: bool,
        medium: bool,
    ) -> &wgpu::RenderPipeline {
        self.pipelines[ShaderId::Mesh as usize]
            .cascade_view
            .as_ref()
            .expect("the mesh shader has coated twins")
            .get_coated(self.gpu.device(), variant, viewmodel, medium)
    }

    /// The mesh shader's `irradiance` debug-view twin for `variant`, built on the view's first frame.
    fn irradiance_view_pipeline(
        &self,
        variant: MeshVariant,
        viewmodel: bool,
        medium: bool,
    ) -> &wgpu::RenderPipeline {
        self.pipelines[ShaderId::Mesh as usize]
            .cascade_view
            .as_ref()
            .expect("the mesh shader has cascade-view twins")
            .get_irradiance(self.gpu.device(), variant, viewmodel, medium)
    }

    /// A scene shader's probe-capture pipeline (four targets) for `variant`.
    fn capture_pipeline(&self, id: ShaderId, variant: MeshVariant) -> &wgpu::RenderPipeline {
        let variants = self.pipelines[id as usize]
            .capture
            .as_ref()
            .unwrap_or_else(|| panic!("{} has no capture pipeline variants", id.label()));
        &variants[variant.index()]
    }

    /// The mesh shader's medium-mask pipeline (four targets) for `variant`.
    fn medium_pipeline(&self, id: ShaderId, variant: MeshVariant) -> &wgpu::RenderPipeline {
        let variants = self.pipelines[id as usize]
            .medium
            .as_ref()
            .unwrap_or_else(|| panic!("{} has no medium pipeline variants", id.label()));
        &variants[variant.index()]
    }

    /// The projector's decal pipeline for `blend` (`Multiply` or `Add`).
    fn decal_pipeline(&self, blend: ProjectorBlend) -> &wgpu::RenderPipeline {
        let pair = self.pipelines[ShaderId::Projector as usize]
            .decal
            .as_ref()
            .expect("the projector shader has decal twins");
        &pair[blend as usize]
    }

    /// The lit decal pipeline of draw `draw`.
    fn lit_pipeline(&self, draw: LitDraw) -> &wgpu::RenderPipeline {
        &self.pipelines_of_lit(ShaderId::DecalLit)[draw as usize]
    }

    /// The pipelines of a shader that draws in the lit decal pass.
    fn pipelines_of_lit(&self, id: ShaderId) -> &[wgpu::RenderPipeline] {
        self.pipelines[id as usize]
            .lit
            .as_deref()
            .expect("the shader has its lit pipelines")
    }

    /// The reflections shader's two-target pipeline, which also writes the fill to `refl_fill`.
    fn split_pipeline(&self, id: ShaderId) -> &wgpu::RenderPipeline {
        self.pipelines[id as usize]
            .split
            .as_ref()
            .unwrap_or_else(|| panic!("{} has no split pipeline twin", id.label()))
    }

    /// The UI text shader's twin for soft shadow quads.
    fn soft_shadow_pipeline(&self, id: ShaderId) -> &wgpu::RenderPipeline {
        self.pipelines[id as usize]
            .soft_shadow
            .as_ref()
            .unwrap_or_else(|| panic!("{} has no soft shadow pipeline twin", id.label()))
    }

    /// The transparent layer twin of a sprite, particle or text pipeline.
    /// The `Rgba16Float` twin when the layer `format` is that (it carries the weighted medium in blue).
    fn transparent_depth_pipeline(
        &self,
        id: ShaderId,
        format: ludion_render_graph::TextureFormat,
    ) -> &wgpu::RenderPipeline {
        let pipelines = &self.pipelines[id as usize];
        let twin = if format == ludion_render_graph::TextureFormat::Rgba16Float {
            pipelines.transparent_medium.as_ref()
        } else {
            pipelines.transparent_depth.as_ref()
        };
        twin.unwrap_or_else(|| panic!("{} has no transparent layer twin", id.label()))
    }

    /// The particle pipeline for `variant`: the scene pass's, or the transparent layer twin for the
    /// layer `format`.
    fn particle_pipeline(
        &self,
        variant: ParticleVariant,
        layer: Option<ludion_render_graph::TextureFormat>,
    ) -> &wgpu::RenderPipeline {
        let Some(index) = ParticleVariant::OTHERS.iter().position(|v| *v == variant) else {
            return match layer {
                Some(format) => self.transparent_depth_pipeline(ShaderId::Particle, format),
                None => self.pipeline(ShaderId::Particle),
            };
        };
        let variants = self.pipelines[ShaderId::Particle as usize]
            .particle
            .as_ref()
            .expect("the particle shader builds its variants");
        match layer {
            Some(ludion_render_graph::TextureFormat::Rgba16Float) => {
                &variants.transparent_medium[index]
            }
            Some(_) => &variants.transparent_depth[index],
            None => &variants.main[index],
        }
    }

    /// A hash of the shader code a probe capture runs: every registry shader as composed now (so a
    /// reload moves it), plus the compute shaders outside the registry, composed (the IBL as
    /// reloaded). Registry-wide rather than a capture subset: an extra shader only costs a
    /// recapture, a missing one is a stale cube.
    pub(crate) fn capture_code_key(&self) -> u64 {
        if let Some(key) = self.capture_code_key.get() {
            return key;
        }
        let mut bytes = Vec::new();
        let mut part = |name: &str, source: &str| {
            for text in [name, source] {
                bytes.extend_from_slice(&(text.len() as u64).to_le_bytes());
                bytes.extend_from_slice(text.as_bytes());
            }
        };
        for id in ShaderId::all() {
            part(id.file_name(), &self.compose(id, None));
        }
        for shader in ComputeShader::ALL {
            let composed = match shader {
                ComputeShader::Ibl => self.compose_ibl(None, None),
                _ => shader.composed(),
            };
            part(shader.file_name(), &composed);
        }
        let key = ludion_assets::content_hash(&bytes);
        self.capture_code_key.set(Some(key));
        key
    }

    /// Installs freshly built pipelines into the slot `id` indexes.
    fn set_pipeline(&mut self, id: ShaderId, pipelines: ShaderPipelines) {
        self.pipelines[id as usize] = pipelines;
    }

    /// The underlying adapter's human-readable name (for logs and skip messages).
    pub fn adapter_name(&self) -> &str {
        self.gpu.adapter_name()
    }

    /// Whether the device can sample `format` — by adapter feature, never by OS.
    ///
    /// # Example (requires a GPU adapter)
    /// ```no_run
    /// use ludion_assets::cooked::CompressedFormat;
    /// let renderer = ludion_renderer::Renderer::new().unwrap();
    /// let _bc7 = renderer.supports_compressed(CompressedFormat::Bc7);
    /// ```
    pub fn supports_compressed(&self, format: CompressedFormat) -> bool {
        self.gpu.supports_compressed(format)
    }

    /// The cook target this device samples (`Desktop` BC7, else `Ios` ASTC), or `None` when it
    /// supports neither.
    ///
    /// # Example (requires a GPU adapter)
    /// ```no_run
    /// let renderer = ludion_renderer::Renderer::new().unwrap();
    /// let _target = renderer.cook_target();
    /// ```
    pub fn cook_target(&self) -> Option<CookTarget> {
        self.gpu.cook_target()
    }

    /// Every cook target this device samples, `Desktop` before `Ios`; empty when it supports
    /// neither. [`Renderer::cook_target`] is the head.
    ///
    /// # Example (requires a GPU adapter)
    /// ```no_run
    /// let renderer = ludion_renderer::Renderer::new().unwrap();
    /// let _targets = renderer.cook_targets();
    /// ```
    pub fn cook_targets(&self) -> Vec<CookTarget> {
        self.gpu.cook_targets()
    }

    /// The underlying adapter's backend (e.g. `"Vulkan"`, `"Metal"`).
    pub fn adapter_backend(&self) -> &str {
        self.gpu.adapter_backend()
    }

    /// Sets which optional effects this machine renders and how hard each one works
    /// ([`Quality::FULL`] / [`QualityParams::FULL`] until a host calls this).
    ///
    /// Both halves arrive together because a host resolves them together: a machine's toggles and
    /// its sample counts come from one setting, and letting them be set apart would let a renderer
    /// draw a quality nobody chose.
    ///
    /// Render-only: nothing here touches sim state, a `WorldHash` or a snapshot — two machines at
    /// different qualities run the same simulation and differ only in pixels.
    pub fn set_quality(&mut self, quality: Quality, params: QualityParams) {
        self.quality = quality;
        self.quality_params = params;
        if let Some(slab) = self.cloud_march.get() {
            slab.set_march(&self.gpu, self.slab_march());
        }
    }

    /// Sets the anti-aliasing every following frame applies after `composite`
    /// ([`AntiAliasing::Off`] until a host calls this).
    ///
    /// A client setting beside [`set_quality`](Renderer::set_quality), switchable at any frame:
    /// `Smaa` uploads its two lookup tables on first use and keeps them, and its transients exist
    /// only in the frames whose graph schedules the passes. No quality preset masks it, and `Off`
    /// renders exactly the frame this renderer rendered before the setting existed. Render-only:
    /// nothing here touches sim state, a `WorldHash` or a snapshot.
    pub fn set_anti_aliasing(&mut self, anti_aliasing: AntiAliasing) {
        if anti_aliasing == AntiAliasing::Smaa && self.smaa_luts.is_none() {
            self.smaa_luts = Some(SmaaLuts::upload(&self.gpu));
        }
        self.anti_aliasing = anti_aliasing;
    }

    /// The anti-aliasing this renderer applies.
    pub fn anti_aliasing(&self) -> AntiAliasing {
        self.anti_aliasing
    }

    /// Sets the player's brightness, an EV offset added to the exposure compensation before the
    /// tonemap in both exposure modes (`0.0` until a host calls this).
    ///
    /// A client setting beside [`set_anti_aliasing`](Renderer::set_anti_aliasing): at `0.0` the
    /// frame is exactly the one rendered without the setting. Render-only: nothing here touches sim
    /// state, a `WorldHash` or a snapshot.
    pub fn set_brightness(&mut self, ev: f32) {
        self.brightness = ev;
    }

    /// The brightness this renderer applies, in EV.
    pub fn brightness(&self) -> f32 {
        self.brightness
    }

    /// Switches the GPU frustum cull (on by default). Off, the frame graph has no `cull` pass and
    /// every draw is direct, which renders the same image. A host switch, like
    /// [`set_quality`](Renderer::set_quality): never on the wire, hashed or snapshotted.
    pub fn set_frustum_culling(&mut self, on: bool) {
        self.frustum_culling = on;
    }

    /// Whether this renderer draws a chain's coarser levels: the device places a level run with
    /// `first_instance`, else every mesh draws level 0.
    pub fn draws_lod_levels(&self) -> bool {
        self.gpu.supports_indirect_first_instance() && !self.force_level_zero
    }

    /// Whether the frame culls on the GPU.
    pub fn frustum_culling(&self) -> bool {
        self.frustum_culling
    }

    /// How many views the last prepared main frame wanted culled beyond the cull's capacity (the
    /// instance buffer must fit one storage binding). Those views draw every caster directly, so the
    /// image is unchanged and only the saving is lost. Views fill in the order camera, sun, local, so
    /// the count is deterministic; 0 with culling off.
    pub fn cull_over_cap_views(&self) -> u32 {
        self.cull_over_cap.get()
    }

    /// What the last prepared frame did to the persistent static buffers.
    #[cfg(test)]
    pub(crate) fn last_static_update(&self) -> StaticUpdate {
        self.last_static_update.get()
    }

    /// Whether the persistent static buffers are held.
    #[cfg(test)]
    pub(crate) fn statics_held(&self) -> bool {
        self.static_gpu.borrow().is_some()
    }

    /// Arms or disarms the cull's counts readback: armed, each frame's cull copies its indirect args
    /// into a three-deep ring and skips the sample when the ring is full (see
    /// [`collect_cull_stats`](Renderer::collect_cull_stats)). Disarmed costs one `Option` test per
    /// frame. Arming discards any earlier samples.
    pub fn set_cull_stats(&self, armed: bool) {
        *self.cull_stats.borrow_mut() = armed.then(CullStatsRing::new);
    }

    /// The finished samples of the armed ring, one `Vec` per sampled frame; empty when disarmed.
    /// `wait` blocks until every filed sample has finished, so it is for after a measured loop and
    /// never inside a frame; without it, only samples the GPU already completed come back.
    pub fn collect_cull_stats(&self, wait: bool) -> Vec<Vec<CullViewCount>> {
        self.cull_stats
            .borrow_mut()
            .as_mut()
            .map_or_else(Vec::new, |ring| ring.collect(&self.gpu, wait))
    }

    /// Arms or disarms the per-cascade split of the sun's cascaded shadow pass. Armed, a frame timed
    /// through a `PassTimingRing` records each cascade tile as its own render pass with its own
    /// timestamp pair, reported as `shadow/cascade_N` (and, with the segment trace armed, its CPU
    /// record time); untimed frames and the anchored single-box shadow are unchanged. The pixels
    /// are identical, but the command stream is not — one depth store and load per extra pass on a
    /// tile GPU — so an armed run measures a slightly different frame. Off by default.
    pub fn set_split_sun_cascades(&self, armed: bool) {
        self.split_sun_cascades.set(armed);
    }

    /// Arms or disarms the metered exposure's readback: armed, each metered frame copies its verdict
    /// texel into a three-deep ring and skips the sample when the ring is full (see
    /// [`collect_meter_readings`](Renderer::collect_meter_readings)). A frame with no meter files
    /// nothing. Arming discards any earlier samples.
    pub fn set_meter_readback(&self, armed: bool) {
        *self.meter_readback.borrow_mut() = armed.then(MeterRing::new);
    }

    /// The finished readings of the armed ring, oldest first; empty when disarmed. `wait` blocks
    /// until every filed reading has finished, so it is for after a render and never inside a
    /// frame; without it, only readings the GPU already completed come back.
    pub fn collect_meter_readings(&self, wait: bool) -> Vec<MeterReading> {
        self.meter_readback
            .borrow_mut()
            .as_mut()
            .map_or_else(Vec::new, |ring| ring.collect(&self.gpu, wait))
    }

    /// The post chain a main-frame scene runs: the scene's authored effects, masked by the machine's
    /// quality, plus the client's anti-aliasing. The probe-capture graph builds its own and has none.
    fn frame_chain(&self, scene: &RenderScene) -> PostChain {
        let chain = PostChain::for_scene(scene).masked(&self.quality, &self.quality_params);
        PostChain {
            aa: self.anti_aliasing,
            // A chain keeps the pass with the frustum test off, so levels select identically on and
            // off; a device that cannot place a level run draws level 0 only.
            cull: chain
                .cull
                .map(|shape| CullShape {
                    levels: if self.draws_lod_levels() {
                        shape.levels
                    } else {
                        1
                    },
                    ..shape
                })
                .filter(|shape| self.frustum_culling || shape.levels > 1),
            ..chain
        }
    }

    /// The quality this renderer draws at.
    pub fn quality(&self) -> Quality {
        self.quality
    }

    /// The parameters this renderer draws at.
    pub fn quality_params(&self) -> QualityParams {
        self.quality_params
    }

    /// Names the directory reflection-probe captures are kept in, or `None` (the default) to capture
    /// every probe fresh. With a store, a probe whose content key has an entry loads it and any other
    /// probe is captured and written back, so a hit and a miss give identical bytes; a missing or
    /// corrupt entry is just a miss, and a write that fails is dropped. Changing the directory makes
    /// the next frame resolve the probes again.
    ///
    /// A host setting like [`set_quality`](Renderer::set_quality): never sim state, never hashed.
    ///
    /// # Example
    /// ```
    /// use ludion_renderer::Renderer;
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// let mut renderer = match Renderer::new() {
    ///     Ok(renderer) => renderer,
    ///     Err(_) => return Ok(()), // no GPU adapter
    /// };
    /// renderer.set_probe_store(Some(std::env::temp_dir().join("probes")));
    /// renderer.set_probe_store(None);
    /// # Ok(())
    /// # }
    /// ```
    pub fn set_probe_store(&mut self, dir: Option<std::path::PathBuf>) {
        self.probes.set_store(dir);
    }

    /// What the probe resolves did: the count of resolves that ran GPU work, and the last one's
    /// probes with their store keys and whether each loaded from the store.
    pub fn probe_resolve(&self) -> crate::ProbeResolve {
        self.probes.report()
    }

    /// Holds (`true`) or releases (`false`) the baked GI baseline: while held, a bake-cache
    /// *content* miss (grid, lights) that has a cache to fall back on serves those volumes and
    /// reports staleness ([`gi_stale`](Renderer::gi_stale)) instead of re-baking. A structural miss
    /// (probe spacing, lattice count, bounce on or off, ray count) always re-bakes, and so does the
    /// first-ever bake — there is nothing to serve.
    ///
    /// A host/session setting, exactly as [`set_quality`](Renderer::set_quality) is: never sim
    /// state, never hashed, never snapshotted. It exists because every unmarked mover in a live
    /// world writes a new bake key, so an editor enabling GI on a moving scene would otherwise pay a
    /// full bake per frame. Default `false`, so every one-shot path — `ludion render`, goldens,
    /// replays — bakes exactly as it always did.
    pub fn set_gi_hold(&mut self, hold: bool) {
        self.gi_bake.set_hold(hold);
    }

    /// Whether the last frame this renderer resolved served a *held* GI bake — one baked under
    /// inputs the frame no longer has. Recomputed per frame, never latched: a world that returns to
    /// the held baseline stops being stale. Always `false` when nothing holds the baseline, and on a
    /// frame with no `GiVolume`.
    pub fn gi_stale(&self) -> bool {
        self.gi_bake.stale()
    }

    /// Renders `scene` at `size` and returns the final image as packed RGBA8 — always
    /// [`size.output`](FrameSize::output) pixels, whatever the render extent was.
    ///
    /// # Errors
    /// `L2012` if `size` fails [`FrameSize::validate`]; `L2001`/`L2002` if the (fixed) graph fails
    /// to schedule — it never does — or `L2005` on a readback failure; `L2010`/`L2011` if the GPU
    /// rejected the work or the device was lost.
    ///
    /// A mesh over a buffer limit is no error: it draws nothing, and
    /// [`refused_meshes`](Renderer::refused_meshes) names it.
    pub fn render(
        &self,
        scene: &RenderScene,
        size: FrameSize,
    ) -> Result<RenderedImage, Diagnostic> {
        let size = size.validate()?;
        let (graph, output) = build_frame_graph(size, self.frame_chain(scene));
        let scheduled = schedule(&graph)?;
        let recorder = self.prepare_frame(scene, size, None)?;
        self.gpu.execute(&scheduled, output, &recorder)
    }

    /// [`render`](Renderer::render), reporting the frame's preparation phases to `observer`.
    ///
    /// A fencing observer's frame fences after each GPU phase, so the GPU time of an upload or a bake is
    /// attributed to it instead of to the readback wait; the pixels are identical to `render`'s.
    ///
    /// # Errors
    /// As [`render`](Renderer::render).
    ///
    /// # Example
    /// ```no_run
    /// use ludion_renderer::{FrameObserver, FramePhase, FrameSize, RenderScene, Renderer};
    ///
    /// struct Count(u32);
    /// impl FrameObserver for Count {
    ///     fn fences(&self) -> bool {
    ///         true
    ///     }
    ///     fn begin(&mut self, _: FramePhase) {}
    ///     fn end(&mut self, _: FramePhase) {
    ///         self.0 += 1;
    ///     }
    /// }
    ///
    /// let renderer = Renderer::new()?;
    /// let scene = RenderScene::empty((1280, 720));
    /// let mut observer = Count(0);
    /// let image = renderer.render_observed(&scene, FrameSize::native(1280, 720), &mut observer)?;
    /// # let _ = image;
    /// # Ok::<(), ludion_core::diagnostics::Diagnostic>(())
    /// ```
    pub fn render_observed(
        &self,
        scene: &RenderScene,
        size: FrameSize,
        observer: &mut dyn FrameObserver,
    ) -> Result<RenderedImage, Diagnostic> {
        let size = size.validate()?;
        let (graph, output) = build_frame_graph(size, self.frame_chain(scene));
        let scheduled = schedule(&graph)?;
        let recorder = self.prepare_frame(scene, size, Some(observer))?;
        self.gpu.execute(&scheduled, output, &recorder)
    }

    /// Creates a [`StreamReadback`] ring sized for a `size` render, reused across the live frame
    /// stream (recreated by the caller when the render size changes).
    ///
    /// # Errors
    /// `L2012` if `size` fails [`FrameSize::validate`]; `L2001`/`L2002` if the (fixed) graph fails
    /// to schedule — it never does.
    pub fn new_stream_readback(
        &self,
        size: FrameSize,
    ) -> Result<StreamReadback<FrameIndex>, Diagnostic> {
        let size = size.validate()?;
        // The readback ring is sized from the output target's extent + format, which neither the
        // post chain nor the render scale changes — so the minimal chain is fine here;
        // `render_streamed` rebuilds the graph per frame with the scene's actual chain.
        let (graph, output) = build_frame_graph(size, PostChain::default());
        let scheduled = schedule(&graph)?;
        Ok(self.gpu.new_stream_readback(&scheduled, output))
    }

    /// Creates a [`PassTimingRing`] for pipelined per-pass GPU timing of streamed frames. Reusable
    /// across frames and render sizes; on an adapter without `TIMESTAMP_QUERY` it allocates nothing
    /// and its samples carry no timings.
    pub fn new_pass_timing_ring(&self) -> PassTimingRing<FrameIndex> {
        self.gpu.new_pass_timing_ring()
    }

    /// Blocks until the GPU has finished every submitted command — the wait a timed whole frame
    /// ends on.
    ///
    /// # Errors
    /// `L2013` when the GPU stops finishing work during the wait, `L2011` if the device is lost as
    /// well or the poll fails (see [`Gpu::wait`]).
    pub fn wait_idle(&self) -> Result<(), Diagnostic> {
        self.gpu.wait()?.map_err(|error| {
            Diagnostic::new(
                ludion_core::codes::code::RENDER_DEVICE_LOST,
                format!("the GPU device was lost while waiting for idle ({error})"),
            )
            .with_help(
                "the GPU device was lost (driver reset/TDR, sleep, removed eGPU); restart the \
                     host — recovery is not supported",
            )
        })
    }

    /// Non-blocking-drains the oldest completed per-pass timing sample from `ring`, or `None` while
    /// it is still in flight — the timing counterpart of [`collect_streamed`](Renderer::collect_streamed).
    ///
    /// The sample carries the stamp of the frame it *measured*, one to three frames behind the one
    /// collecting it. Losing a sample is never an error (see [`PassTimingRing`]), so there is no
    /// `Result` to handle: "nothing ready" and "that one is gone" are the same `None`.
    pub fn collect_pass_timings(
        &self,
        ring: &mut PassTimingRing<FrameIndex>,
    ) -> Option<(FrameIndex, FrameTiming)> {
        ring.try_collect_timings(&self.gpu)
    }

    /// Submits `scene` as one streamed frame stamped with `stamp`, then non-blocking-collects every
    /// finished readback and returns the newest — the non-stalling live-streaming path (mirrors
    /// [`render`](Renderer::render), which blocks). Returns the collected `(frame index, image)` if
    /// one completed this pass, else `None`. Blocks only when every ring slot is in flight: it
    /// waits once and drains the ring (the ~2-frame worst-case latency).
    ///
    /// `timing` arms per-pass GPU timing for this frame (collected later, out of band, via
    /// [`PassTimingRing::try_collect_timings`]); `None` submits exactly the commands the untimed
    /// path does.
    ///
    /// # Errors
    /// The errors of [`render_frame`](Renderer::render_frame).
    pub fn render_streamed(
        &self,
        scene: &RenderScene,
        size: FrameSize,
        ring: &mut StreamReadback<FrameIndex>,
        stamp: FrameIndex,
        timing: Option<&mut PassTimingRing<FrameIndex>>,
    ) -> Result<Option<(FrameIndex, RenderedImage)>, Diagnostic> {
        self.render_frame(
            scene,
            size,
            ring,
            stamp,
            timing,
            FrameSinks {
                readback: true,
                present: None,
            },
            None,
        )
    }

    /// Renders one frame of `scene` and hands its output to the sinks `sinks` names — the general
    /// form of [`render_streamed`](Renderer::render_streamed), which is the both-defaults case
    /// (`readback: true`, no present target).
    ///
    /// The passes are recorded exactly once whatever the sinks are; only what happens to the
    /// finished texture afterwards changes. With `readback` off the ring is untouched and the call
    /// returns `None` — the windowed path that pays no encode. With no present target the submitted
    /// commands are byte-for-byte what they were before in-process presentation existed.
    ///
    /// # Errors
    /// `L2012` if `size` fails [`FrameSize::validate`]; `L2001`/`L2002` if the (fixed) graph fails
    /// to schedule — it never does — `L2005` on a readback failure, `L2007` if the present target's
    /// surface fails permanently, or `L2010`/`L2011` if the GPU rejected the work or the device was
    /// lost.
    ///
    /// `observer` receives the frame's preparation phases, [`FramePhase::Graph`] first (see
    /// [`FrameObserver`]); `None` submits exactly what an unobserved frame does.
    #[allow(clippy::too_many_arguments)]
    pub fn render_frame(
        &self,
        scene: &RenderScene,
        size: FrameSize,
        ring: &mut StreamReadback<FrameIndex>,
        stamp: FrameIndex,
        timing: Option<&mut PassTimingRing<FrameIndex>>,
        sinks: FrameSinks<'_>,
        mut observer: Option<&mut dyn FrameObserver>,
    ) -> Result<Option<(FrameIndex, RenderedImage)>, Diagnostic> {
        let size = size.validate()?;
        begin_phase(&mut observer, FramePhase::Graph);
        let (graph, output) = build_frame_graph(size, self.frame_chain(scene));
        let scheduled = schedule(&graph);
        end_phase(&mut observer, FramePhase::Graph);
        let scheduled = scheduled?;
        let recorder = self.prepare_frame(scene, size, observer)?;
        self.gpu
            .render_frame(&scheduled, output, &recorder, ring, stamp, timing, sinks)
    }

    /// Non-blocking-collects every finished readback, returning the newest, without submitting a
    /// new frame — drains tail frames of a burst once nothing new is owed. Returns `None` if none
    /// is ready yet.
    ///
    /// # Errors
    /// `L2005` if a readback's map completed with an error.
    pub fn collect_streamed(
        &self,
        ring: &mut StreamReadback<FrameIndex>,
    ) -> Result<Option<(FrameIndex, RenderedImage)>, Diagnostic> {
        ring.try_collect(&self.gpu)
    }

    /// Renders `scene` once with per-pass timestamp queries and returns the timings as JSON — one
    /// entry per scheduled pass (`scene`, the bloom pyramid's eleven, `composite`, plus whatever the
    /// scene's [`PostChain`] adds), in scheduled order.
    ///
    /// Reuses the frame graph's single timings machinery
    /// ([`Gpu::dump_timings_json`](ludion_render_graph::Gpu)); on adapters without
    /// `TIMESTAMP_QUERY` the JSON degrades to `{"timestamps_supported": false, ...}` rather than
    /// failing. Timing values are wall-clock GPU measurements — the JSON *shape* is stable, the
    /// numbers are not.
    ///
    /// # Errors
    /// `L2012` if `size` fails [`FrameSize::validate`]; `L2005` if timestamp readback fails on a
    /// timestamp-capable adapter.
    pub fn dump_timings_json(
        &self,
        scene: &RenderScene,
        size: FrameSize,
    ) -> Result<String, Diagnostic> {
        let size = size.validate()?;
        let recorder = self.prepare_frame(scene, size, None)?;
        let (mut graph, output) = build_frame_graph(size, self.frame_chain(scene));
        if let Some(terrain) = &recorder.terrain {
            terrain.set_counters(&mut graph);
        }
        let scheduled = schedule(&graph)?;
        self.gpu
            .dump_timings_json(&scheduled, output, Some(&recorder))
    }

    /// Bakes (or reuses the cache for) `scene`'s GI probe volume and reads it back to the CPU as raw
    /// SH-L1 visibility texels plus the bounce DC term, then — when the scene schedules injection —
    /// dispatches and reads back the dynamic term too, the same way a real frame's
    /// `Renderer::prepare_frame` would build it. This is the `ludion render
    /// --dump-gi` payload's material, flat-indexed `x + count.x·(y + count.y·z)` (`scene.gi`'s own
    /// `count` names the shape, matching `WorldVoxelGrid`'s flat order).
    ///
    /// The dump always runs at this renderer's own quality (the CLI never lowers it below `FULL`),
    /// so `gi_inject::scheduled_lattice`'s three **content** gates — no
    /// `GiVolume`, `bounce: 0.0`, no `GiDynamic`-marked light — are the only reasons the dynamic
    /// term can come back `None`; the
    /// machine's own switch, which only ever *masks* a scheduled pass, cannot be the reason a dump
    /// never reached (`Plan/gi-wave3-dynamic-injection.md` §10's "don't fabricate the quality
    /// reason").
    ///
    /// `None` when `scene` carries no `GiData` (no `GiVolume`, or one authored over a scene with no
    /// geometry to voxelize). The CLI checks `scene.gi` and reports `L2104` before this is ever
    /// reached, so this is a defensive fallback, not a load-bearing path.
    ///
    /// # Errors
    /// `L2005` if the GPU readback fails (device lost, out of memory).
    pub fn read_gi_probes(&self, scene: &RenderScene) -> Result<Option<GiReadback>, Diagnostic> {
        let voxel = self.voxel_bake.resolve(&self.gpu, scene.voxel.as_deref());
        let (Some(grid), Some(gi), Some(voxel)) =
            (scene.voxel.as_deref(), scene.gi.as_ref(), voxel.as_ref())
        else {
            return Ok(None);
        };
        // The lattice this machine bakes, which at anything below `full` is coarser than the one the
        // scene authored — so the readback's `count`-shaped flat order is this one's.
        let gi = &scaled_lattice(gi, self.quality_params.gi_probe_scale);
        let rays = self.quality_params.gi_rays;
        let lights = static_lights(&scene.lights, &scene.gi_lights.points);
        let spots = static_spots(&scene.spot_lights, &scene.gi_lights);
        let mut readback = self.gi_bake.resolve_and_read(
            &self.gpu,
            &BakeInput {
                grid,
                origin: scene.origin,
                gi,
                albedo: &voxel.albedo,
                occupancy: &voxel.emissive_occupancy,
                lights: &lights,
                spots: &spots,
                sun: scene.lit_sun(),
                rays,
            },
        )?;

        if crate::gi_inject::scheduled_lattice(scene).is_some() {
            // A second `resolve` over the identical `BakeInput` — a cache hit against the bake
            // `resolve_and_read` just performed (or refreshed) above, never a second bake — because
            // `resolve_and_read` hands back read CPU data, not the GPU hit-cache buffer the
            // injection replays.
            let resolved = self.gi_bake.resolve(
                &self.gpu,
                Some(BakeInput {
                    grid,
                    origin: scene.origin,
                    gi,
                    albedo: &voxel.albedo,
                    occupancy: &voxel.emissive_occupancy,
                    lights: &lights,
                    spots: &spots,
                    sun: scene.lit_sun(),
                    rays,
                }),
            );
            let hits = resolved.hits.as_ref().expect(
                "scheduled_lattice's bounce>0.0 gate implies the bake wrote a real hit cache",
            );
            let dynamic = self.gi_inject.resolve_and_read(
                &self.gpu,
                InjectInput {
                    grid,
                    origin: scene.origin,
                    gi,
                    albedo: &voxel.albedo,
                    hits,
                    lights: &scene.lights,
                    spots: &scene.spot_lights,
                    rays: resolved.rays,
                },
            )?;
            readback.dynamic = Some(dynamic.into_iter().map(|p| [p[0], p[1], p[2]]).collect());
        }

        Ok(Some(readback))
    }

    /// The vertex buffer for a primitive shape (asset meshes take the indexed path, never this).
    fn mesh_of(&self, shape: MeshShape) -> &MeshBuffer {
        match shape {
            MeshShape::Cube => &self.meshes[0],
            MeshShape::Plane => &self.meshes[1],
            MeshShape::Sphere => &self.meshes[2],
            MeshShape::Asset(_) => unreachable!("asset meshes draw through build_mesh_asset_draws"),
        }
    }

    /// Runs the GPU phase `work`, bracketed as `phase` for an observer. When the observer
    /// [`fences`](FrameObserver::fences), the device is fenced before the phase ends so the GPU time
    /// of what `work` submitted is attributed to it; otherwise, and unobserved, `work` runs as is.
    pub(crate) fn observed_phase<T>(
        &self,
        observer: &mut Option<&mut dyn FrameObserver>,
        phase: FramePhase,
        work: impl FnOnce() -> T,
    ) -> T {
        let Some(observer) = observer.as_deref_mut() else {
            return work();
        };
        observer.begin(phase);
        let out = work();
        if observer.fences() {
            // A lost or stalled device surfaces at execute, as it does unobserved.
            let _ = self.gpu.wait();
        }
        observer.end(phase);
        out
    }

    /// The GPU, for the sibling modules that record their own submits.
    pub(crate) fn gpu(&self) -> &Gpu {
        &self.gpu
    }

    /// The image-based-lighting pipelines, which prefilter probe captures too.
    pub(crate) fn ibl(&self) -> &Ibl {
        &self.ibl
    }

    /// The mip-chain blit.
    #[cfg(test)]
    pub(crate) fn mipgen(&self) -> &MipGen {
        &self.mipgen
    }

    /// The edge of a probe face and of the sky's specular cube (`QualityParams::ibl_specular_size`).
    pub(crate) fn ibl_specular_size(&self) -> u32 {
        self.quality_params.ibl_specular_size
    }

    /// Renders one derived probe-face scene through the capture graph and copies the result into
    /// `dest` and, when given, its emissive part into `emissive_dest`; `light` names what of the
    /// face's light is kept. With `measure`, also returns the irradiance at the face's camera,
    /// composed from the face scene's own environment, GI volumes and ambient (`probe_relight.wgsl`).
    ///
    /// # Errors
    /// `L2010` / `L2011` if the GPU rejected the work or the device was lost.
    pub(crate) fn capture_probe_face(
        &self,
        face_scene: &RenderScene,
        face_size: u32,
        light: FaceLight,
        measure: bool,
        dest: wgpu::TexelCopyTextureInfo<'_>,
        emissive_dest: Option<wgpu::TexelCopyTextureInfo<'_>>,
    ) -> Result<Option<AxisIrradiance>, Diagnostic> {
        let size = FrameSize::native(face_size, face_size);
        let chain = PostChain::for_scene(face_scene)
            .masked(&self.quality, &self.quality_params)
            .without_medium();
        let (graph, output, emissive) = build_probe_capture_graph(face_size, chain);
        let schedule = schedule(&graph).expect("the probe capture graph schedules");
        // The capture graph declares no cull, so the face prepares none and its shadow pass draws directly.
        let chain = PostChain {
            cull: None,
            ..self.frame_chain(face_scene)
        };
        let mut recorder = self.prepare_frame_with(
            face_scene,
            size,
            None,
            CacheEviction::Keep,
            chain,
            light != FaceLight::WithoutDirectSun,
        )?;
        recorder.face_sunlight = light == FaceLight::Sunlight;
        let mut copies = vec![(output, dest)];
        copies.extend(emissive_dest.map(|dest| (emissive, dest)));
        self.gpu.execute_into(&schedule, &recorder, &copies)?;
        if !measure {
            return Ok(None);
        }
        let measured = self.probe_relight.measure(
            &self.gpu,
            &recorder.resolved_env,
            &recorder.resolved_gi,
            recorder.gi_strengths,
            face_scene.ambient,
            &[face_scene.camera.position],
        )?;
        Ok(Some(measured[0]))
    }

    /// The baked and the live diffuse irradiance at each of `scene`'s probes, in [`probe_rank`]
    /// order (the order `reflections` indexes them): `baked` is the value stored with the capture,
    /// `live` the relight kernel run over the probe's centre against this frame's environment and
    /// GI volumes. A static scene has them bit-equal, which makes the relight ratio exactly 1.
    /// Resolves (captures or loads) the probes first; empty for a probe-free scene.
    ///
    /// # Errors
    /// `L2010` / `L2011` if the GPU rejected the work or the device was lost.
    pub fn read_probe_irradiance(
        &self,
        scene: &RenderScene,
    ) -> Result<Vec<ProbeIrradiance>, Diagnostic> {
        if scene.probes.is_empty() {
            return Ok(Vec::new());
        }
        let recorder = self.prepare_frame(scene, FrameSize::native(64, 64), None)?;
        // No frame is drawn here to refuse what the preparation failed at.
        if let Some(fault) = self.gpu.take_fault() {
            return Err(fault);
        }
        let Some(cubes) = self.probes.cubes() else {
            return Ok(Vec::new());
        };
        let held = &scene.probes[..scene.probes.len().min(MAX_PROBES)];
        let mut order: Vec<usize> = (0..held.len()).collect();
        order.sort_by(|&a, &b| probe_rank(&held[a], &held[b]));
        let centres: Vec<Vec3> = order.iter().map(|&i| held[i].position).collect();
        let live = self.probe_relight.measure(
            &self.gpu,
            &recorder.resolved_env,
            &recorder.resolved_gi,
            recorder.gi_strengths,
            scene.ambient,
            &centres,
        )?;
        Ok(order
            .iter()
            .zip(live)
            .map(|(&i, live)| ProbeIrradiance {
                baked: cubes.irradiance[i],
                live,
            })
            .collect())
    }

    /// Uploads every per-frame resource and returns the recorder that will draw it. `size` rides
    /// along because the resolve pass needs the render extent its source was drawn at, which a
    /// `RecordedPass` (which knows only its own target) cannot tell it.
    ///
    /// A main frame writes its bone palette, packed mesh instances and cull items in place into three
    /// grow-only [`ReusedBuffer`]s; a derived frame ([`CacheEviction::Keep`]: probe faces, views)
    /// allocates its own, since two recorders sharing one buffer before either submits would both
    /// read the last write. Every other per-frame buffer is allocated fresh each frame.
    ///
    /// An `observer` brackets each preparation phase, fencing after the GPU ones when it
    /// [`fences`](FrameObserver::fences); `None` leaves the frame exactly as it was.
    ///
    /// # Errors
    /// `L2010` / `L2011` if a live probe capture met a GPU fault.
    fn prepare_frame(
        &self,
        scene: &RenderScene,
        size: FrameSize,
        observer: Option<&mut dyn FrameObserver>,
    ) -> Result<FrameRecorder<'_>, Diagnostic> {
        self.prepare_frame_with(
            scene,
            size,
            observer,
            CacheEviction::Evict,
            self.frame_chain(scene),
            true,
        )
    }

    /// [`prepare_frame`](Self::prepare_frame) with the cache policy and the chain named: a probe
    /// capture passes [`CacheEviction::Keep`] so its derived scene, which leaves out decals and reads a
    /// frozen world, cannot evict what the main frame holds, and a chain without a cull. Without
    /// `direct_sun` the mesh passes' sun gives no light; everything else that reads the scene's sun
    /// (the sky, the GI bake) keeps it.
    fn prepare_frame_with(
        &self,
        scene: &RenderScene,
        size: FrameSize,
        mut observer: Option<&mut dyn FrameObserver>,
        eviction: CacheEviction,
        chain: PostChain,
        direct_sun: bool,
    ) -> Result<FrameRecorder<'_>, Diagnostic> {
        let device = self.gpu.device();
        // Every read of the sky below takes this, never the scene's.
        let sky = self.frame_sky(scene);
        begin_phase(&mut observer, FramePhase::Views);
        let views = self
            .probes
            .resolve(self, scene, &mut observer)
            .and_then(|()| {
                if scene.views.is_empty() {
                    Ok(Vec::new())
                } else {
                    views::render_views(self, scene)
                }
            });
        end_phase(&mut observer, FramePhase::Views);
        let view_targets = views?;
        begin_phase(&mut observer, FramePhase::Palette);
        // Camera uniform.
        let view_proj = scene.depth_view_proj();
        let camera_raw = Camera {
            view_proj: view_proj.to_cols_array_2d(),
            cam_pos: scene.camera.position.extend(1.0).to_array(),
            view_forward: scene.camera.view_forward_lane(),
        };
        let camera_buf = init_buffer(
            device,
            wgpu::BufferUsages::UNIFORM,
            bytemuck::bytes_of(&camera_raw),
        );
        let camera_bg = uniform_bind_group(device, self.layouts.get(LayoutId::Camera), &camera_buf);

        // The GPU bone palette: entry 0 is identity so the buffer is never empty and the scene's own
        // entries start at offset 1 (`bone_offset == 0`, unskinned, never reads entry 0 or any other),
        // then the scene's own model-space bone matrices, column-major to match WGSL's `mat4x4` layout
        // exactly (`Mat4::to_cols_array`).
        // Only a main frame rewrites the reused buffers: it is prepared and submitted before the next
        // main frame's prepare, and its derived frames (views, probe faces) finish before these writes.
        let reuse_frame_buffers = matches!(eviction, CacheEviction::Evict);
        let bone_palette_buf = if reuse_frame_buffers {
            let matrix = std::mem::size_of::<[f32; 16]>();
            let len = (1 + scene.bone_palette.len()) * matrix;
            self.frame_palette
                .write(device, self.gpu.queue(), len as u64, |mut view| {
                    let matrices = std::iter::once(&Mat4::IDENTITY).chain(&scene.bone_palette);
                    for (k, m) in matrices.enumerate() {
                        view.slice(k * matrix..(k + 1) * matrix)
                            .copy_from_slice(bytemuck::bytes_of(&m.to_cols_array()));
                    }
                })
        } else {
            let palette: Vec<[f32; 16]> = std::iter::once(Mat4::IDENTITY.to_cols_array())
                .chain(scene.bone_palette.iter().map(Mat4::to_cols_array))
                .collect();
            init_buffer(
                device,
                wgpu::BufferUsages::STORAGE,
                bytemuck::cast_slice(&palette),
            )
        };
        let camera_skin_bg = skin_bind_group(
            device,
            self.layouts.get(LayoutId::CameraSkin),
            CAMERA_BINDING,
            &camera_buf,
            &bone_palette_buf,
        );
        let (viewmodel_camera_skin_bg, viewmodel_camera_bg) = scene
            .viewmodel_view_proj()
            .map(|view_proj| {
                let raw = Camera {
                    view_proj: view_proj.to_cols_array_2d(),
                    ..camera_raw
                };
                let buf = init_buffer(
                    device,
                    wgpu::BufferUsages::UNIFORM,
                    bytemuck::bytes_of(&raw),
                );
                let skin = skin_bind_group(
                    device,
                    self.layouts.get(LayoutId::CameraSkin),
                    CAMERA_BINDING,
                    &buf,
                    &bone_palette_buf,
                );
                let plain = uniform_bind_group(device, self.layouts.get(LayoutId::Camera), &buf);
                (Some(skin), Some(plain))
            })
            .unwrap_or((None, None));
        end_phase(&mut observer, FramePhase::Palette);

        begin_phase(&mut observer, FramePhase::Lights);
        // The clustered light group: the header uniform + the three storage buffers. Recreated per
        // frame like every other per-frame upload — light population, positions and the cell tables
        // all change frame to frame, so there is nothing to persist.
        #[cfg(not(test))]
        let cluster_build = ClusterBuild::Culled;
        // Under `cfg(test)` only, the conformance oracle can point this at the degenerate build and
        // render the same scene both ways through this same pipeline
        // (`Plan/clustered-forward.md` decision 7). A shipping build has no such switch: the line
        // above is then the only one that exists, and `ClusterBuild` has only one variant.
        #[cfg(test)]
        let cluster_build = self.cluster_build.get();
        let lights_raw = build_lights(scene, size.render, cluster_build);
        let lights_bg = lights_bind_group(device, self.layouts.get(LayoutId::Lights), &lights_raw);
        end_phase(&mut observer, FramePhase::Lights);

        begin_phase(&mut observer, FramePhase::Sun);
        // Sun uniform (mesh group 2). Zeroed for a sunless scene — `Sun.color` is then zero and the
        // mesh shader's sun term vanishes (no shader permutation, `Plan/shadow-mapping.md` decision 6
        // / constraint 6). The same buffer feeds the shadow pass's `ShadowView` (its first 64 bytes
        // are `light_space`), so there is one sun upload per frame, not two.
        //
        // The chain — already masked — decides whether the light-space matrix is real: it is the one
        // answer to "does a shadow map exist this frame", shared with the graph the executor builds.
        let sun_cascades = chain
            .sun_cascades
            .and_then(|_| fit_sun_cascades(scene, &self.quality_params, chain.shafts));
        debug_assert_eq!(
            sun_cascades.as_ref().map(|fit| fit.count),
            chain.sun_cascades,
            "the graph and the fit agree on the cascade count",
        );
        #[cfg(test)]
        let sun_cascades = self.sun_cascade_override.get().or(sun_cascades);
        let sun_lanes = scene
            .sun
            .as_ref()
            .map_or_else(SunCascadeLanes::default, |sun| {
                sun_cascade_lanes(sun_cascades.as_ref(), sun, scene.camera.view)
            });
        let sun_cascade_view = sun_cascade_view(scene, chain.shadow_map.is_some(), &sun_lanes);
        let mut sun_raw = build_sun(
            scene,
            chain.shadow_map.is_some(),
            &self.quality_params,
            &sun_lanes,
        );
        if !direct_sun {
            sun_raw.color = [0.0; 4];
        }
        let sun_buf = init_buffer(
            device,
            wgpu::BufferUsages::UNIFORM,
            bytemuck::bytes_of(&sun_raw),
        );
        end_phase(&mut observer, FramePhase::Sun);

        // Resolve each unique texture the scene references through the content-hash cache: upload on a
        // miss, reuse the cached GPU texture on a hit (see [`Renderer::texture_cache`]).
        let atmosphere_sky = matches!(sky.mode, SkyMode::Atmosphere { .. }) && scene.sun.is_some();
        let (textures, mesh_assets, cull_bounds_buf, resolved_env, sky_bg, sky_march, haze) = self
            .observed_phase(&mut observer, FramePhase::Upload, || {
                let textures = self.resolve_textures(scene, eviction);

                // The material maps those meshes bind, resolved (and mip-generated) before the
                // meshes themselves, because a mesh's upload builds the group-4 bind group that
                // reads them.
                self.resolve_mesh_textures(scene, eviction);

                // Resolve each unique asset mesh through the content-hash cache (same policy as
                // textures), then group instances by asset index for indexed instanced draws.
                let mesh_assets = self.resolve_mesh_assets(scene, eviction);
                let cull_bounds_buf = self.resolve_cull_bounds(scene, &mesh_assets);

                // IBL environment (mesh group 3): prefilter (cache-keyed) when a scene has an
                // `Environment`, else the 1×1 fallback cubes + flag off. The group's bind group is
                // built in `record_scene`, where the graph's AO transient is resolved. The sky bind
                // group is built only when present.
                // An unlit view resolves no IBL (flat ambient) and still draws the sky; a `None` here
                // returns the fallback without evicting the main frame's cached sky.
                let ibl_sky = match (sky.mode, &scene.sun) {
                    (SkyMode::Atmosphere { sun }, Some(light)) => {
                        IblSky::Atmosphere(AtmosphereSky {
                            to_sun: -light.direction,
                            sun,
                            air: &Air::EARTH,
                            tables: self.atmosphere_tables(),
                        })
                    }
                    _ => IblSky::Gradient,
                };
                let mut resolved_env = self.ibl.resolve(
                    &self.gpu,
                    sky.environment.as_ref().filter(|_| !scene.unlit),
                    ibl_sky,
                    self.quality_params.ibl_specular_size,
                );
                resolved_env.overcast = sky.clouds.map_or([0.0; 4], |c| c.overcast_lane());
                // Ahead of the sky's bind group, which takes the table's horizon.
                let table = self.resolve_sky_view(scene, &sky);
                let horizon = table.as_ref().map_or(0.0, |t| t.horizon);
                let haze = table.filter(|_| sky_shares_fog(scene));
                let sky_bg = sky
                    .environment
                    .as_ref()
                    .filter(|_| scene.background.is_none())
                    .map(|env| self.sky_bind_group(device, scene, &sky, env, horizon));
                let sky_march = sky_bg.is_some() && self.sky_march(scene);
                if sky_bg.is_some() {
                    self.ensure_sky_resources(sky_march, atmosphere_sky);
                }
                (
                    textures,
                    mesh_assets,
                    cull_bounds_buf,
                    resolved_env,
                    sky_bg,
                    sky_march,
                    haze,
                )
            });

        begin_phase(&mut observer, FramePhase::Statics);
        self.resolve_statics(scene, &mesh_assets, eviction);
        end_phase(&mut observer, FramePhase::Statics);

        // The voxelizer's grid, uploaded to its content-hash-cached holder (`voxel_bake.rs`), then
        // the sky-visibility bake that traces it (`gi_bake.rs`). `scene.voxel` is `None` for every
        // scene that authors no `GiVolume` — neither runs, `resolved_gi` is the fallback volume with
        // its flag off, and the mesh pass takes the historical path.
        let (voxel, resolved_gi, gi) =
            self.observed_phase(&mut observer, FramePhase::GiBake, || {
                // A derived frame (`CacheEviction::Keep`) that draws without GI leaves the main frame's
                // cached grid and bake alone.
                let keep = matches!(eviction, CacheEviction::Keep);
                let voxel = if keep {
                    self.voxel_bake
                        .resolve_keeping(&self.gpu, scene.voxel.as_deref())
                } else {
                    self.voxel_bake.resolve(&self.gpu, scene.voxel.as_deref())
                };
                // The static half of the light set, in extract order. The partition is the bake's contract
                // (`gi_bake::static_lights`), so an *unmarked* light a system moves re-bakes exactly as an
                // unmarked moved mesh re-voxelizes, while a marked one costs nothing. Built only for a scene
                // that resolved a `GiData`, so a scene with no `GiVolume` pays neither the walk nor the
                // allocation.
                let (bake_lights, bake_spots) = match scene.gi {
                    Some(_) => (
                        static_lights(&scene.lights, &scene.gi_lights.points),
                        static_spots(&scene.spot_lights, &scene.gi_lights),
                    ),
                    None => (Vec::new(), Vec::new()),
                };
                // The lattice this machine bakes: the scene's own at `full`, re-laid at a coarser probe
                // spacing below it. Resolved once here, so the bake, the injection and the chain the graph
                // was built from cannot disagree about how many probes exist.
                let gi = scene
                    .gi
                    .as_ref()
                    .map(|gi| scaled_lattice(gi, self.quality_params.gi_probe_scale));
                let bake_input = match (scene.voxel.as_deref(), gi.as_ref(), voxel.as_ref()) {
                    (Some(grid), Some(gi), Some(voxel)) => Some(BakeInput {
                        grid,
                        origin: scene.origin,
                        gi,
                        albedo: &voxel.albedo,
                        occupancy: &voxel.emissive_occupancy,
                        lights: &bake_lights,
                        spots: &bake_spots,
                        sun: scene.lit_sun(),
                        rays: self.quality_params.gi_rays,
                    }),
                    _ => None,
                };
                let resolved_gi = if keep {
                    self.gi_bake.resolve_keeping(&self.gpu, bake_input)
                } else {
                    self.gi_bake.resolve(&self.gpu, bake_input)
                };
                (voxel, resolved_gi, gi)
            });
        // The dynamic half of the same bounce term. `chain.gi_inject` — already masked — is the one
        // predicate: uploading exactly when the graph declares the pass is what keeps the recorder
        // from ever being handed a volume it has nothing to write into. A `Some` chain entry implies
        // a `GiVolume` at a non-zero bounce, so the bake ran with its bounce half on and its hit
        // cache is real; the `?`s below are the type system's copy of that argument, not branches a
        // scene can take — which is what the `debug_assert` beneath them says out loud.
        let gi_inject = chain.gi_inject.and_then(|_| {
            let (grid, gi, voxel, hits) = (
                scene.voxel.as_deref()?,
                gi.as_ref()?,
                voxel.as_ref()?,
                resolved_gi.hits.as_ref()?,
            );
            Some(self.gi_inject.prepare(
                &self.gpu,
                InjectInput {
                    grid,
                    origin: scene.origin,
                    gi,
                    albedo: &voxel.albedo,
                    hits,
                    lights: &scene.lights,
                    spots: &scene.spot_lights,
                    // The count the bake behind `hits` actually traced, handed over rather than
                    // re-read: a replay that divides by anything else recovers directions the march
                    // never took.
                    rays: resolved_gi.rays,
                },
            ))
        });
        debug_assert_eq!(
            chain.gi_inject.is_some(),
            gi_inject.is_some(),
            "the graph declares the gi_inject pass exactly when this upload exists",
        );
        debug_assert!(
            chain
                .gi_inject
                .is_none_or(|count| gi.is_some_and(|gi| gi.count == count)),
            "the volume the graph declared and the lattice the dispatch writes are one lattice",
        );
        // The strengths come from the authored component rather than from `ResolvedGi`, which
        // describes where the volume sits and not how hard it is applied. A scene with no `GiVolume`
        // contributes 0 to both, which the zero flag beside it already makes moot.
        let gi_strengths = GiStrengths {
            sky_visibility: scene.gi.as_ref().map_or(0.0, |gi| gi.sky_visibility),
            bounce: scene.gi.as_ref().map_or(0.0, |gi| gi.bounce),
        };

        begin_phase(&mut observer, FramePhase::Batch);
        // The static runs reach the frame's packed buffers by GPU copy; the dynamics are written here.
        let mut static_copies: Vec<StaticCopy> = Vec::new();
        let (batch, static_items) = {
            let mut slot = self.static_gpu.borrow_mut();
            let held = slot.as_mut().filter(|_| scene.statics.count > 0);
            let batch = build_mesh_batch(
                scene,
                device,
                self.gpu.queue(),
                &mesh_assets,
                held.as_deref(),
                &mut static_copies,
                reuse_frame_buffers.then_some(&self.frame_instances),
            );
            let items = held.map(|gpu| {
                if gpu.remap(&batch.static_buckets, self.gpu.queue())
                    && matches!(
                        self.last_static_update.get(),
                        StaticUpdate::Quiet
                            | StaticUpdate::Patched { .. }
                            | StaticUpdate::Moved { .. }
                    )
                {
                    self.last_static_update.set(StaticUpdate::Remapped);
                }
                gpu.items_buffer().clone()
            });
            (batch, items)
        };
        let static_count = static_items.as_ref().map_or(0, |_| scene.statics.count);
        let MeshBatch {
            draws: mesh_draws,
            asset_draws: mesh_asset_draws,
            instances: mesh_instances,
            static_buckets: _,
        } = batch;
        // The silhouette mask's own draws and the composite lanes that read it; empty and zeroed on a
        // frame with none, which is the frozen path.
        let (silhouette_draws, silhouette_asset_draws) = if chain.silhouette {
            silhouette::build_silhouette_draws(scene, device, &mesh_assets)
        } else {
            (Vec::new(), Vec::new())
        };
        end_phase(&mut observer, FramePhase::Batch);
        begin_phase(&mut observer, FramePhase::PassInputs);
        let silhouette_lanes = silhouette::composite_lanes(scene, size.render.1, chain.silhouette);
        // The reflections pass's probes: the ranked list and its cell masks, with the sky's
        // intensity when an `Environment` exists.
        let probe_cubes = self.probes.cubes();
        let (probe_list, probe_masks) = crate::probe_shade::build_probe_list(
            scene,
            probe_cubes.as_ref(),
            lights_raw.header.grid,
            size.render,
        );
        // The live irradiance at each ranked probe's capture point, the relight's numerator, written
        // by the `probe_relight` graph pass. No cubes means an empty list, so the dispatch is empty.
        let probe_relight = chain.probe_relight.then(|| {
            let centres: Vec<Vec3> = probe_list.probes[..probe_list.header[0] as usize]
                .iter()
                .map(|probe| Vec3::new(probe.center[0], probe.center[1], probe.center[2]))
                .collect();
            self.probe_relight.prepare(
                device,
                &resolved_env,
                &resolved_gi,
                gi_strengths,
                scene.ambient,
                &centres,
            )
        });
        // The metered-exposure upload: present exactly when the graph schedules the meter, which
        // `composite` then reads as its last optional input.
        let exposure_meter = chain
            .exposure_meter_scheduled()
            .then(|| scene.post.and_then(|post| post.meter))
            .flatten()
            .map(|meter| {
                let slice = scene.viewmodel.as_ref().map_or(0.0, |v| v.depth_slice);
                self.exposure_meter.prepare(device, meter, slice)
            });
        let probe_list_buf = init_buffer(
            device,
            wgpu::BufferUsages::UNIFORM,
            bytemuck::bytes_of(&probe_list),
        );
        let probe_mask_buf = init_buffer(
            device,
            wgpu::BufferUsages::STORAGE,
            bytemuck::cast_slice(&probe_masks),
        );
        let probe_emissive_view = probe_cubes
            .as_ref()
            .and_then(|c| c.emissive.as_ref().map(|(_, view)| view.clone()));
        let probe_sunlight_view = probe_cubes
            .as_ref()
            .and_then(|c| c.sunlight.as_ref().map(|(_, view)| view.clone()));
        let probe_cube_view = probe_cubes.map(|c| c.view);

        let occlusion_atlas = chain
            .drop_shadow_atlas
            .and_then(|_| occlusion_atlas(scene.drop_shadows.len()));
        let drop_shadows = if occlusion_atlas.is_some() {
            scene.drop_shadows.clone()
        } else {
            Vec::new()
        };
        let decals = if chain.decals || chain.lit_decals {
            self.build_decal_frame(scene)
        } else {
            DecalFrame::default()
        };
        debug_assert_eq!(
            chain.decal_receivers,
            !decals.receivers.is_empty(),
            "the graph schedules decal_receivers exactly when a decal lists a mesh",
        );
        let local_shadow = chain
            .local_shadow_atlas
            .map(|edge| plan_local_shadows(scene, edge));
        let (scatter_lights, scatter_views) =
            medium_pass::lanes_for(scene, chain.local_scatter, local_shadow.as_ref());
        debug_assert!(
            local_shadow
                .as_ref()
                .is_none_or(|plan| !plan.views.is_empty()),
            "the graph schedules local_shadow exactly when a light is granted a view",
        );
        end_phase(&mut observer, FramePhase::PassInputs);
        begin_phase(&mut observer, FramePhase::Cull);
        // Only the cull reads the bounds; a frame without one draws its casters directly.
        let (caster_bounds, caster_lod_radii) = if chain.cull.is_some() {
            let asset_bounds: Vec<AssetBounds> = mesh_assets
                .iter()
                .map(|asset| asset.bounds.clone())
                .collect();
            (
                instance_bounds(
                    &scene.meshes.slice(static_count..),
                    &asset_bounds,
                    &scene.bone_palette,
                ),
                instance_lod_radii(&scene.meshes.slice(static_count..), &asset_bounds),
            )
        } else {
            (Vec::new(), Vec::new())
        };
        // The boxes the cull keeps the sun's casters with, in the order the shadow passes address
        // them: each cascade's caster box, else the one anchored map.
        let sun_maps: Vec<Mat4> = match (&sun_cascades, chain.shadow_map, &scene.sun) {
            (Some(fit), _, _) => self.cascade_cull_spaces(scene, fit),
            (None, Some(_), Some(sun)) => vec![sun.light_space],
            _ => Vec::new(),
        };
        let local_cull_base = 1 + sun_maps.len() as u32;
        let local_frusta = local_shadow
            .iter()
            .flat_map(|plan| &plan.views)
            .map(|view| {
                let CullVolume::Frustum(frustum) = view.cull;
                frustum
            });
        let (cull_views, over_cap) = chain.cull.map_or_else(Default::default, |shape| {
            let lod = LodView::of_camera(
                scene.cull_camera.as_ref().unwrap_or(&scene.camera),
                scene.lod.bias + self.quality_params.lod_bias,
            );
            cull_views(
                scene.cull_view_proj(),
                &sun_maps,
                local_frusta,
                lod,
                scene.lod.shadow_levels,
                self.frustum_culling,
                shape,
            )
        });
        let stats = self.cull_stats.borrow().is_some();
        let cull_names = if stats {
            cull_view_names(
                sun_maps.len(),
                sun_cascades.is_some(),
                local_shadow.as_ref().map_or(0, |plan| plan.views.len()),
                cull_views.len(),
            )
        } else {
            Vec::new()
        };
        if chain.cull.is_some() || matches!(eviction, CacheEviction::Evict) {
            self.cull_over_cap.set(over_cap);
        }
        // A scene whose only world meshes draw nothing (an empty or unknown asset) packs no
        // instances: the pass is still scheduled, and records as an empty compute pass.
        let cull = chain
            .cull
            .zip(mesh_instances.as_ref())
            .map(|(shape, instances)| {
                let world = || {
                    let prims = mesh_draws.iter().filter(|d| !d.viewmodel).map(|d| {
                        (
                            d.first,
                            d.count,
                            self.mesh_of(d.shape).vertex_count,
                            &d.sources,
                            Chain::NONE,
                            d.statics,
                        )
                    });
                    let assets = mesh_asset_draws.iter().filter(|d| !d.viewmodel).map(|d| {
                        let indices: Vec<u32> = std::iter::once(d.mesh.index_count)
                            .chain(d.mesh.levels.iter().map(|l| l.index_count))
                            .collect();
                        let chain = Chain::of(&d.mesh.screen, &indices, shape.levels);
                        (
                            d.first,
                            d.count,
                            d.mesh.index_count,
                            &d.sources,
                            chain,
                            d.statics,
                        )
                    });
                    prims.chain(assets)
                };
                let buckets: Vec<WorldBucket<'_>> = world()
                    .map(
                        |(first, count, elements, sources, chain, statics)| WorldBucket {
                            first,
                            count,
                            elements,
                            sources,
                            chain,
                            statics,
                        },
                    )
                    .collect();
                world_cull(
                    device,
                    self.gpu.queue(),
                    &self.cull_pipelines,
                    WorldCullInput {
                        instances,
                        meshes: &scene.meshes,
                        static_count,
                        bounds: &caster_bounds,
                        lod_radii: &caster_lod_radii,
                        buckets: &buckets,
                        views: &cull_views,
                        stats,
                        names: cull_names,
                        bounds_table: &cull_bounds_buf,
                        shape,
                        static_items: static_items.as_ref(),
                        copies: &mut static_copies,
                        reuse: reuse_frame_buffers.then_some(&self.frame_cull_items),
                    },
                )
            });
        // Queue order puts the copies after any earlier frame and before this frame's own passes.
        if let Some(copies) = StaticCopy::encode(device, &static_copies) {
            self.gpu.submit(copies);
        }
        end_phase(&mut observer, FramePhase::Cull);
        begin_phase(&mut observer, FramePhase::Draws);
        let statics = scene.statics;
        let casts = caster_flags(
            &scene.meshes,
            statics.some_not_casting,
            statics.count,
            |m| m.cast_shadows,
        );
        let rain_casts = caster_flags(
            &scene.meshes,
            statics.some_not_rain_occluding,
            statics.count,
            |m| m.rain_occluder,
        );
        let (local_views, light_shadow) = local_shadow_tables(
            local_shadow.as_ref(),
            scene.lights.len() + scene.spot_lights.len(),
        );
        let local_views_buf = init_buffer(
            device,
            wgpu::BufferUsages::STORAGE,
            bytemuck::cast_slice(&local_views),
        );
        let light_shadow_buf = init_buffer(
            device,
            wgpu::BufferUsages::STORAGE,
            bytemuck::cast_slice(&light_shadow),
        );
        let ground_marker_draw = self.build_ground_marker_draw(scene, device);
        let debug_line_draw = self.build_debug_line_draw(scene, device);
        let sprite_draws = self.build_sprite_draws(scene, device, &textures);
        let particle_draw = self.build_particle_draw(
            scene,
            device,
            &textures,
            chain.particles_soft.then_some(size.render),
            view_proj.inverse(),
        );
        let trail_draw = build_trail_draw(scene, device);
        let rain_draw = self.build_rain_draw(scene, size, device);
        let wet = chain
            .rain
            .then_some(scene.rain.as_ref())
            .flatten()
            .map(|rain| {
                rain::WetFrame::new(rain, scene.camera.position, scene.origin, chain.rain_view)
            });
        let text_draws = self.build_text_draws(scene, device, &textures);
        let screen_effects: Vec<ScreenEffectData> = scene
            .screen_effects
            .iter()
            .take(usize::from(chain.screen_effects))
            .copied()
            .collect();
        let ui_batches = ui_segments(&scene.ui, &screen_effects)
            .into_iter()
            .map(|segment| self.build_ui_batches(segment, device, &textures, &view_targets))
            .collect();

        let (lut_view, lut_params) = self.lut_view(scene);
        let terrain = self.prepare_terrain(scene, &sun_maps, reuse_frame_buffers)?;

        let motion = chain
            .motion_blur_scheduled()
            .then(|| motion_blur::MotionFrame::new(scene, size));
        let recorder = FrameRecorder {
            face_sunlight: false,
            r: self,
            size,
            camera_bg,
            camera_skin_bg,
            viewmodel_camera_skin_bg,
            viewmodel_camera_bg,
            viewmodel_slice: scene.viewmodel.as_ref().map_or(0.0, |v| v.depth_slice),
            bone_palette_buf,
            lights_bg,
            probe_list_buf,
            probe_mask_buf,
            probe_relight,
            exposure_meter,
            probe_cube_view,
            probe_emissive_view,
            probe_sunlight_view,
            sun_buf,
            local_views_buf,
            light_shadow_buf,
            sun: scene.sun,
            has_shadow_map: chain.shadow_map.is_some(),
            transparent_lighting: chain.blended || chain.rain_shadowed || chain.particles_shadowed,
            has_ao: chain.ssao,
            has_shafts: chain.shafts,
            has_medium_scatter: chain.medium_scatter,
            has_medium_gi: chain.medium_gi,
            has_mesh_medium: chain.mesh_medium_scheduled(),
            has_mesh_coat: chain.mesh_coat,
            scatter_lights,
            scatter_views,
            has_dof: chain.dof,
            has_anamorphic: chain.anamorphic,
            lut_view,
            lut_params,
            has_transparent_depth: chain.transparent_depth_scheduled(),
            has_transparent_medium: chain.transparent_medium_scheduled(),
            has_smaa: chain.smaa_scheduled(),
            has_paint: chain.paint_scheduled(),
            paint_reduced: chain.paint_reduced().is_some(),
            resample_owns_output: chain.resample_owns_output(size),
            ssr_view: chain.ssr.zip(chain.ssr_view).map(|(scale, view)| {
                let levels =
                    crate::ssr_pyramid::levels(crate::ssr_pyramid::trace_extent(size, scale));
                (view, levels)
            }),
            resolved_env,
            resolved_gi,
            gi_inject,
            gi_strengths,
            sky_bg,
            sky_march,
            atmosphere_sky,
            haze,
            background: scene.background,
            environment: sky.environment,
            post: sky.post,
            view_proj,
            inv_view_proj: view_proj.inverse(),
            reflection_space: crate::ssr_trace::ReflectionSpace::of(scene, chain.ssr.is_some()),
            camera_position: scene.camera.position,
            view_forward: scene.camera.view_forward_lane(),
            proj_y: scene.camera.projection.y_axis.y,
            mesh_draws,
            mesh_asset_draws,
            silhouette_draws,
            silhouette_asset_draws,
            has_silhouette: chain.silhouette,
            blended_draw: blended::build_blended_draw(scene, device, &mesh_assets),
            silhouette_lanes,
            cull,
            cull_bounds_buf,
            drop_shadows,
            occlusion_atlas,
            decals,
            ribbons: self.build_ribbon_draws(scene, device, eviction),
            motion,
            local_shadow,
            sun_cascades,
            sun_cascade_view,
            irradiance_view: scene.debug_view == Some(crate::DebugView::Irradiance),
            cloud_lanes: scene.cloud_lanes(),
            sun_lanes,
            local_cull_base,
            sun_tile: chain.shadow_map.unwrap_or_default(),
            casts,
            rain_casts,
            ground_marker_draw,
            debug_line_draw,
            sprite_draws,
            particle_draw,
            terrain,
            trail_draw,
            rain_draw,
            wet,
            text_draws,
            ui_batches,
            screen_effects,
        };
        end_phase(&mut observer, FramePhase::Draws);
        Ok(recorder)
    }

    /// Packs the scene's decals for both decal passes and resolves each batch's maps from the mesh-map
    /// cache ([`Renderer::resolve_mesh_textures`] has uploaded every map a decal names).
    fn build_decal_frame(&self, scene: &RenderScene) -> DecalFrame {
        let cache = self.mesh_texture_cache.borrow();
        let resolve = |first: usize,
                       pick: fn(&DecalMaps) -> &Option<MeshTexture>,
                       srgb: bool,
                       key: MapKey|
         -> Option<(GpuTexture, TextureWrap)> {
            let (_, wrap) = key?;
            let map = pick(&scene.decals[first].maps).as_ref()?;
            Some((cache.get(&mesh_texture_key(map, srgb, None))?.clone(), wrap))
        };
        let draws_of = |batches: Vec<DecalBatch>| -> Vec<DecalDraw> {
            batches
                .into_iter()
                .map(|batch| DecalDraw {
                    blend: batch.blend,
                    range: batch.range,
                    map: resolve(batch.first, |m| &m.base_color, true, batch.map),
                    normal: resolve(batch.first, |m| &m.normal, false, batch.normal),
                    metallic_roughness: resolve(
                        batch.first,
                        |m| &m.metallic_roughness,
                        false,
                        batch.metallic_roughness,
                    ),
                })
                .collect()
        };
        let (instances, receiver_ids, batches) = pack_decals(&scene.decals, DecalPass::Projector);
        let draws = draws_of(batches);
        let (lit_instances, lit_receiver_ids, batches) = pack_decals(&scene.decals, DecalPass::Lit);
        let lit_draws = draws_of(batches);
        DecalFrame {
            instances,
            receiver_ids,
            draws,
            lit_instances,
            lit_receiver_ids,
            lit_draws,
            receivers: receiver_union(scene),
        }
    }

    /// Resolves the scene's asset meshes to GPU buffers through the content-hash cache, returning one
    /// [`MeshAssetGpu`] per `scene.mesh_assets` entry (indexed by [`MeshShape::Asset`]).
    ///
    /// Identical policy to [`Renderer::resolve_textures`]: a main frame first evicts every cache
    /// entry it does not reference, then uploads each referenced mesh on a miss and reuse the cached
    /// buffers on a hit. Cloning a [`MeshAssetGpu`] clones wgpu's ref-counted buffer handles, not the
    /// bytes, so a hit does no GPU work — the "same asset referenced twice ⇒ one upload" guarantee.
    fn resolve_mesh_assets(
        &self,
        scene: &RenderScene,
        eviction: CacheEviction,
    ) -> Vec<MeshAssetGpu> {
        let mut cache = self.mesh_asset_cache.borrow_mut();
        let referenced: HashSet<u64> = scene
            .mesh_assets
            .iter()
            .chain(&scene.prewarm)
            .map(|m| m.hash)
            .collect();
        eviction.retain(&mut cache, |hash| referenced.contains(hash));
        let mut resolve = |m: &std::sync::Arc<MeshData>| {
            cache
                .entry(m.hash)
                .or_insert_with(|| {
                    self.count_upload(|u| u.mesh_assets += 1);
                    let upload = |mesh: &MeshData| {
                        let material_bg = self.material_bind_group(
                            self.gpu.device(),
                            mesh.textures.as_ref(),
                            mesh.double_sided,
                        );
                        upload_mesh_asset(self.gpu.device(), mesh, material_bg)
                    };
                    let mut asset = upload(m);
                    asset.levels = m.lods.iter().map(|lod| upload(&lod.mesh)).collect();
                    asset.screen = m.lods.iter().map(|lod| lod.screen_size).collect();
                    asset
                })
                .clone()
        };
        let drawn = scene.mesh_assets.iter().map(&mut resolve).collect();
        for m in &scene.prewarm {
            resolve(m);
        }
        drawn
    }

    /// Brings the persistent static buffers up to `scene.statics`; a main frame whose scene has none
    /// drops them.
    fn resolve_statics(
        &self,
        scene: &RenderScene,
        meshes: &[MeshAssetGpu],
        eviction: CacheEviction,
    ) {
        let mut slot = self.static_gpu.borrow_mut();
        if scene.statics.count == 0 {
            if matches!(eviction, CacheEviction::Evict) {
                *slot = None;
            }
            self.last_static_update.set(StaticUpdate::Quiet);
            return;
        }
        let update = StaticGpu::update(
            &mut slot,
            scene,
            meshes,
            self.gpu.device(),
            self.gpu.queue(),
        );
        self.last_static_update.set(update);
    }

    /// The persistent cull box table for `scene.mesh_assets`: the cached buffer while the asset
    /// hash list is unchanged, else a rebuilt one.
    fn resolve_cull_bounds(&self, scene: &RenderScene, meshes: &[MeshAssetGpu]) -> wgpu::Buffer {
        let key: Vec<u64> = scene.mesh_assets.iter().map(|m| m.hash).collect();
        let mut cached = self.cull_bounds_table.borrow_mut();
        if let Some((cached_key, buffer)) = cached.as_ref()
            && *cached_key == key
        {
            return buffer.clone();
        }
        let assets: Vec<AssetBounds> = meshes.iter().map(|m| m.bounds.clone()).collect();
        let buffer = init_buffer(
            self.gpu.device(),
            wgpu::BufferUsages::STORAGE
                | wgpu::BufferUsages::COPY_DST
                | wgpu::BufferUsages::COPY_SRC,
            bytemuck::cast_slice(&bounds_table(&assets)),
        );
        *cached = Some((key, buffer.clone()));
        buffer
    }

    /// Uploads every material map the scene's asset meshes and their coarser levels
    /// ([`MeshData::lods`]) reference through the
    /// `(content hash, sRGB, encoding)` cache — [`Renderer::resolve_textures`]'s policy exactly: a main frame evicts what it
    /// does not reference, upload the rest on a miss. Fills the cache rather than returning
    /// anything: what reads it is [`Renderer::material_bind_group`], per *mesh*, not per scene index.
    ///
    /// Each upload gets a full mip chain (`mipgen.rs`), because a textured surface at distance is the
    /// normal case for a mesh map and minification without mips aliases.
    fn resolve_mesh_textures(&self, scene: &RenderScene, eviction: CacheEviction) {
        let mut cache = self.mesh_texture_cache.borrow_mut();
        let maps = || {
            let material = scene
                .mesh_assets
                .iter()
                .chain(&scene.prewarm)
                .flat_map(|m| std::iter::once(&**m).chain(m.lods.iter().map(|lod| &*lod.mesh)))
                .filter_map(|m| m.textures.as_ref())
                .flat_map(material_maps);
            let decal = scene.decals.iter().flat_map(|d| decal_maps(&d.maps));
            material.chain(decal)
        };
        let referenced: HashSet<MeshTextureKey> = maps()
            .filter_map(|(map, srgb, cutoff)| map.map(|map| mesh_texture_key(map, srgb, cutoff)))
            .collect();
        eviction.retain(&mut cache, |key| referenced.contains(key));
        for (map, srgb, cutoff) in maps() {
            let Some(map) = map else {
                continue;
            };
            cache
                .entry(mesh_texture_key(map, srgb, cutoff))
                .or_insert_with(|| {
                    self.count_upload(|u| u.mesh_maps += 1);
                    self.upload_mesh_map(map, srgb, cutoff)
                });
        }
    }

    /// Uploads one scene map in the encoding [`mesh_texture_key`] names. A cooked map was checked
    /// by the engine (`check_compressed`, the device's support), so a refusal here breaks that
    /// contract; the slot gets a white texel rather than a panic in release.
    fn upload_mesh_map(&self, map: &MeshTexture, srgb: bool, cutoff: Option<f32>) -> GpuTexture {
        match &map.image {
            MapImage::Source(image) => match cutoff {
                Some(cutoff) => self.upload_mask_texture(image, srgb, cutoff),
                None => self.upload_mesh_texture(image, srgb),
            },
            MapImage::Cooked(cooked) => upload_compressed_in(&self.gpu, &cooked.image, srgb)
                .unwrap_or_else(|error| {
                    debug_assert!(
                        false,
                        "an unchecked cooked map reached the renderer: {error}"
                    );
                    let white = TextureImage {
                        width: 1,
                        height: 1,
                        rgba: vec![255; 4],
                        hash: cooked.key,
                        filter_linear: false,
                        premultiplied_on_load: false,
                        mean: [1.0; 4],
                    };
                    self.upload_mesh_texture(&white, srgb)
                }),
        }
    }

    /// Uploads one material map and fills its mip chain. `srgb` is the map's role: authored colour
    /// (base colour, emissive) decodes from sRGB, a measurement (metallic-roughness, normal, occlusion)
    /// is already linear and must not be decoded twice.
    fn upload_mesh_texture(&self, image: &TextureImage, srgb: bool) -> GpuTexture {
        let format = if srgb {
            wgpu::TextureFormat::Rgba8UnormSrgb
        } else {
            wgpu::TextureFormat::Rgba8Unorm
        };
        let levels = mip_level_count(image.width, image.height);
        let uploaded = upload_texture_in(
            &self.gpu,
            image.width,
            image.height,
            &image.rgba,
            format,
            levels,
        );
        self.mipgen.generate(&self.gpu, &uploaded.texture, srgb);
        uploaded
    }

    /// Uploads an `alpha_mode: mask` base-colour map with its mip chain built on the CPU, every level
    /// keeping level 0's alpha coverage at `cutoff` (`ludion_assets::mips::mask_mip_chain`).
    fn upload_mask_texture(&self, image: &TextureImage, srgb: bool, cutoff: f32) -> GpuTexture {
        let format = if srgb {
            wgpu::TextureFormat::Rgba8UnormSrgb
        } else {
            wgpu::TextureFormat::Rgba8Unorm
        };
        let level0 = ludion_assets::mips::Level {
            width: image.width as usize,
            height: image.height as usize,
            rgba: image.rgba.clone(),
        };
        let chain = ludion_assets::mips::mask_mip_chain(level0, srgb, cutoff);
        upload_texture_levels_in(&self.gpu, &chain, format)
    }

    /// The mesh pass's group-4 bind group for one material: the cached view of every map it carries,
    /// the 1×1 default in every slot it does not, the sampler its wrap mode asks for, and the
    /// `flags`/scalar uniform the shader branches on: the map bits, `MATERIAL_ALPHA_MASK` with its
    /// cutoff when `textures` carries one, and `MATERIAL_DOUBLE_SIDED`. No `textures` on a
    /// single-sided mesh (no material document, or a scalar-only one) is
    /// [`Renderer::default_material_bg`] itself — the primitives' group describes exactly that draw.
    ///
    /// **Wrap mode:** one sampler serves all five maps, so the group takes the base-colour map's wrap
    /// when there is one and otherwise the first present map's, in binding order. glTF allows a
    /// per-texture sampler, but a material whose maps disagree about tiling is pathological, and the
    /// base-colour map is the one whose tiling is authored deliberately.
    ///
    /// The frame's [`Renderer::resolve_mesh_textures`] has uploaded every referenced map, so a miss
    /// breaks that contract; release leaves the slot at the default and its flag bit clear, an
    /// untextured draw being the right way to be wrong.
    fn material_bind_group(
        &self,
        device: &wgpu::Device,
        textures: Option<&MeshTextures>,
        double_sided: bool,
    ) -> wgpu::BindGroup {
        if textures.is_none() && !double_sided {
            return self.default_material_bg.clone();
        }
        let mut views = default_material_views(&self.white, &self.material_defaults);
        let cache = self.mesh_texture_cache.borrow();
        let mut material = MeshMaterial {
            flags: if double_sided {
                MATERIAL_DOUBLE_SIDED
            } else {
                0
            },
            ..UNTEXTURED_MATERIAL
        };
        let mut wrap = None;
        if let Some(textures) = textures {
            for (slot, ((map, srgb, cutoff), bit)) in material_maps(textures)
                .into_iter()
                .zip(MATERIAL_FLAGS)
                .enumerate()
            {
                let Some(map) = map else {
                    continue;
                };
                let Some(uploaded) = cache.get(&mesh_texture_key(map, srgb, cutoff)) else {
                    debug_assert!(
                        false,
                        "a material map was not uploaded before its bind group"
                    );
                    continue;
                };
                views[slot] = &uploaded.view;
                material.flags |= bit;
                wrap = wrap.or(Some(map.wrap));
            }
            material.normal_scale = textures.normal_scale;
            material.occlusion_strength = textures.occlusion_strength;
            if let Some(cutoff) = textures.alpha_cutoff {
                material.flags |= MATERIAL_ALPHA_MASK;
                material.alpha_cutoff = cutoff;
            }
        }
        let sampler = match wrap.unwrap_or_default() {
            TextureWrap::Repeat => &self.material_sampler_repeat,
            TextureWrap::Clamp => &self.material_sampler_clamp,
            TextureWrap::Mirror => &self.material_sampler_mirror,
        };
        material_bind_group(
            device,
            self.layouts.get(LayoutId::MeshMaterial),
            views,
            sampler,
            material,
        )
    }

    /// Resolves the scene's textures to GPU textures through the content-hash cache, returning one
    /// per `scene.textures` entry (indexed by [`SpriteInstance::texture`]).
    ///
    /// First evicts every cache entry not referenced by this frame — so the cache holds at most one
    /// frame's working set and a scene change cannot leak textures — then uploads each referenced
    /// texture on a miss and reuses the cached handle on a hit. Cloning a [`GpuTexture`] clones wgpu's
    /// reference-counted handles, not the pixels, so a hit does no GPU work. Byte-identical to a fresh
    /// upload: the cached texture holds exactly the same bytes, format, and sampling.
    fn resolve_textures(&self, scene: &RenderScene, eviction: CacheEviction) -> Vec<GpuTexture> {
        let mut cache = self.texture_cache.borrow_mut();
        let referenced: HashSet<(u64, bool)> = scene
            .textures
            .iter()
            .map(|t| (t.hash, t.premultiplied_on_load))
            .collect();
        eviction.retain(&mut cache, |key| referenced.contains(key));
        scene
            .textures
            .iter()
            .map(|t| {
                cache
                    .entry((t.hash, t.premultiplied_on_load))
                    .or_insert_with(|| {
                        self.count_upload(|u| u.textures += 1);
                        upload_texture(&self.gpu, t.width, t.height, &t.rgba)
                    })
                    .clone()
            })
            .collect()
    }

    /// Bumps one [`GpuUploads`] field; called only from a cache-miss closure.
    fn count_upload(&self, bump: impl FnOnce(&mut GpuUploads)) {
        let mut uploads = self.uploads.get();
        bump(&mut uploads);
        self.uploads.set(uploads);
    }

    /// Orders sprites by `(layer, view depth back-to-front, scene order)` — `layer` the primary key —
    /// then batches consecutive runs of the same `(layer, texture)` into instance buffers. A batch's
    /// sampler is the atlas's own `filter` (nearest for a loose texture or the untextured quad); its
    /// per-instance lanes carry the `lit`/`additive` flags and the hit-flash.
    fn build_sprite_draws(
        &self,
        scene: &RenderScene,
        device: &wgpu::Device,
        textures: &[GpuTexture],
    ) -> Vec<SpriteDraw> {
        let order = sprite_order(&scene.camera.view, &scene.sprites);

        // One buffer for the frame; each batch is a byte range of it. A bind group depends on the
        // texture alone, so batches that alternate between textures share their groups.
        let mut raws: Vec<SpriteInstanceRaw> = Vec::with_capacity(order.len());
        let mut batches = Vec::new();
        let mut groups: Vec<(Option<usize>, wgpu::BindGroup)> = Vec::new();
        let mut i = 0;
        while i < order.len() {
            let layer = scene.sprites[order[i]].layer;
            let tex = scene.sprites[order[i]].texture;
            let first = raws.len();
            while i < order.len()
                && scene.sprites[order[i]].layer == layer
                && scene.sprites[order[i]].texture == tex
            {
                let s = &scene.sprites[order[i]];
                let mut flags = 0;
                if s.lit {
                    flags |= shader_gen::FLAG_LIT;
                }
                if s.cloud_per_pixel {
                    flags |= shader_gen::FLAG_CLOUD_PIXEL;
                }
                if s.additive {
                    flags |= shader_gen::FLAG_ADDITIVE;
                }
                // The wrap bit is derived, never authored: a quad that neither tiles nor scrolls
                // stays on the clamping path the sprite goldens were blessed against.
                if s.uv_repeat != SpriteInstance::NO_TILING || s.uv_offset != [0.0, 0.0] {
                    flags |= shader_gen::FLAG_WRAP;
                }
                raws.push(SpriteInstanceRaw {
                    center: s.center.to_array(),
                    right: s.right.to_array(),
                    up: s.up.to_array(),
                    color: s.color,
                    uv: s.uv,
                    flags,
                    flash: [
                        s.flash_color[0],
                        s.flash_color[1],
                        s.flash_color[2],
                        s.flash,
                    ],
                    uv_tile: [
                        s.uv_repeat[0],
                        s.uv_repeat[1],
                        s.uv_offset[0],
                        s.uv_offset[1],
                    ],
                    medium: s.medium,
                });
                i += 1;
            }
            batches.push((layer, tex, first..raws.len()));
        }
        if raws.is_empty() {
            return Vec::new();
        }
        let buffer = init_buffer(
            device,
            wgpu::BufferUsages::VERTEX,
            bytemuck::cast_slice(&raws),
        );
        let stride = size_of::<SpriteInstanceRaw>() as wgpu::BufferAddress;
        batches
            .into_iter()
            .map(|(layer, tex, range)| {
                let tex_bg = match groups.iter().find(|(key, _)| *key == tex) {
                    Some((_, group)) => group.clone(),
                    None => {
                        let (view, linear) = match tex {
                            Some(idx) => (&textures[idx].view, scene.textures[idx].filter_linear),
                            None => (&self.white.view, false),
                        };
                        let sampler = if linear {
                            &self.linear_sampler
                        } else {
                            &self.nearest_sampler
                        };
                        let group =
                            self.texture_bind_group(device, LayoutId::SpriteTex, view, sampler);
                        groups.push((tex, group.clone()));
                        group
                    }
                };
                SpriteDraw {
                    layer,
                    tex_bg,
                    instances: buffer.clone(),
                    range: range.start as wgpu::BufferAddress * stride
                        ..range.end as wgpu::BufferAddress * stride,
                    count: (range.end - range.start) as u32,
                }
            })
            .collect()
    }

    /// Builds the single instance buffer of ground markers, or `None` when the scene authors none.
    ///
    /// `None` is the whole golden-neutrality guarantee: no buffer, no pipeline bound and no draw
    /// issued, so a marker-free scene's recorded command stream is exactly the pre-marker one — the
    /// same structural inversion the sky triangle rests on.
    ///
    /// No depth sorting: markers are coplanar with the ground and blend over each other commutatively
    /// enough that a depth sort would only add an ordering to get wrong. Within a layer they stay in
    /// the extract's ascending-`EntityId` order, which is deterministic by construction.
    fn build_ground_marker_draw(
        &self,
        scene: &RenderScene,
        device: &wgpu::Device,
    ) -> Option<GroundMarkerDraw> {
        let (markers, runs) = ground_marker_runs(&scene.ground_markers);
        if markers.is_empty() {
            return None;
        }
        // Every offset into the profiles rides in its instance, so reordering instances is safe.
        let raws = ground_marker_raws(&markers);
        let dummy = [0.0_f32; 4];
        let profiles = if scene.ground_marker_profiles.is_empty() {
            &dummy[..]
        } else {
            &scene.ground_marker_profiles[..]
        };
        let profiles_buffer = init_buffer(
            device,
            wgpu::BufferUsages::STORAGE,
            bytemuck::cast_slice(profiles),
        );
        let profiles_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("ludion ground marker profiles bind group"),
            layout: self.layouts.get(LayoutId::GroundMarkerProfiles),
            entries: &[wgpu::BindGroupEntry {
                binding: PROFILES_BINDING,
                resource: profiles_buffer.as_entire_binding(),
            }],
        });
        Some(GroundMarkerDraw {
            instances: init_buffer(
                device,
                wgpu::BufferUsages::VERTEX,
                bytemuck::cast_slice(&raws),
            ),
            runs,
            profiles_bg,
        })
    }

    /// Builds the debug-line vertex buffer, or `None` when the scene carries none — no buffer, no
    /// pipeline bound and no draw issued, the same inversion [`Renderer::build_ground_marker_draw`]
    /// rests on (the graph has no overlay pass for such a frame either).
    fn build_debug_line_draw(
        &self,
        scene: &RenderScene,
        device: &wgpu::Device,
    ) -> Option<DebugLineDraw> {
        let raws = debug_line_raws(&scene.debug_lines);
        if raws.is_empty() {
            return None;
        }
        Some(DebugLineDraw {
            verts: init_buffer(
                device,
                wgpu::BufferUsages::VERTEX,
                bytemuck::cast_slice(&raws),
            ),
            count: raws.len() as u32,
        })
    }

    /// Builds the single instance buffer of particles, back-to-front, or `None` when the scene
    /// carries none.
    ///
    /// `None` is the same golden-neutrality inversion [`Renderer::build_ground_marker_draw`] rests
    /// on: no buffer, no pipeline bound and no draw issued, so a particle-free scene's recorded
    /// command stream is exactly the pre-particle one.
    ///
    /// One buffer for the whole list, alpha and additive alike — the additive flag is per instance
    /// rather than per pipeline, so the sort never has to be split. Draws are runs of the sorted
    /// order sharing a texture and a soft flag ([`particle_runs`]); bind groups are cached per
    /// texture as [`Renderer::build_sprite_draws`] does.
    ///
    /// `soft_extent` is the render extent when a world particle fades softly: every group then binds
    /// the soft depth copy of that extent, which the transparents pass fills. `inv_view_proj` is the
    /// inverse of the depth-remapped view-projection the scene depth is written with.
    fn build_particle_draw(
        &self,
        scene: &RenderScene,
        device: &wgpu::Device,
        textures: &[GpuTexture],
        soft_extent: Option<(u32, u32)>,
        inv_view_proj: Mat4,
    ) -> Option<ParticleDraw> {
        let (raws, texs, viewmodel_start) =
            particle_raws_split(&scene.camera.view, &scene.particles);
        if raws.is_empty() {
            return None;
        }
        let soft_depth = soft_extent.map(|(width, height)| {
            self.soft_depth(
                device,
                wgpu::Extent3d {
                    width,
                    height,
                    depth_or_array_layers: 1,
                },
            )
        });
        let soft_view = soft_depth
            .as_ref()
            .map(|t| t.create_view(&wgpu::TextureViewDescriptor::default()));
        let depth_view = soft_view.as_ref().unwrap_or(&self.fallback_shadow.view);
        let view_buf = match soft_extent {
            Some(_) => init_buffer(
                device,
                wgpu::BufferUsages::UNIFORM,
                bytemuck::bytes_of(&ParticleView {
                    inv_view_proj: inv_view_proj.to_cols_array_2d(),
                }),
            ),
            None => self.fallback_particle_view.clone(),
        };
        let softs: Vec<bool> = raws.iter().map(|raw| raw.extra[1] > 0.0).collect();
        let mut groups: Vec<(Option<usize>, wgpu::BindGroup)> = Vec::new();
        let mut runs = Vec::new();
        for (range, tex, variant) in particle_runs(&texs, &softs, viewmodel_start) {
            let tex_bg = match groups.iter().find(|(key, _)| *key == tex) {
                Some((_, group)) => group.clone(),
                None => {
                    let (view, linear) = match tex {
                        Some(idx) => (&textures[idx].view, scene.textures[idx].filter_linear),
                        None => (&self.white.view, false),
                    };
                    let sampler = if linear {
                        &self.linear_sampler
                    } else {
                        &self.nearest_sampler
                    };
                    let group =
                        self.particle_bind_group(device, view, sampler, depth_view, &view_buf);
                    groups.push((tex, group.clone()));
                    group
                }
            };
            runs.push(ParticleRun {
                range,
                tex_bg,
                variant,
            });
        }
        Some(ParticleDraw {
            instances: init_buffer(
                device,
                wgpu::BufferUsages::VERTEX,
                bytemuck::cast_slice(&raws),
            ),
            runs,
            viewmodel_start: viewmodel_start as u32,
            soft_depth,
        })
    }

    /// Builds the glyph-quad draws for all text runs: consecutive runs drawn from one face share a
    /// vertex buffer and atlas bind group, in run order (alpha blending is order-dependent).
    fn build_text_draws(
        &self,
        scene: &RenderScene,
        device: &wgpu::Device,
        textures: &[GpuTexture],
    ) -> Vec<TextDraw> {
        let mut draws = Vec::new();
        let mut i = 0;
        while i < scene.texts.len() {
            let font = scene.texts[i].font;
            let sdf = sdf_attr(font);
            let mut verts: Vec<TextVertexRaw> = Vec::new();
            while let Some(run) = scene.texts.get(i).filter(|run| run.font == font) {
                let z = run.position.z;
                for q in &run.quads {
                    let [l, t, r, b] = q.pos;
                    let [u0, v0, u1, v1] = q.uv;
                    let vert = |x: f32, y: f32, u: f32, v: f32| TextVertexRaw {
                        position: [x, y, z],
                        uv: [u, v],
                        color: run.color,
                        sdf,
                    };
                    let tl = vert(l, t, u0, v0);
                    let tr = vert(r, t, u1, v0);
                    let br = vert(r, b, u1, v1);
                    let bl = vert(l, b, u0, v1);
                    verts.extend_from_slice(&[tl, tr, br, tl, br, bl]);
                }
                i += 1;
            }
            if verts.is_empty() {
                continue;
            }
            draws.push(TextDraw {
                verts: init_buffer(
                    device,
                    wgpu::BufferUsages::VERTEX,
                    bytemuck::cast_slice(&verts),
                ),
                count: verts.len() as u32,
                tex_bg: self.font_bind_group(device, font, textures),
            });
        }
        draws
    }

    /// The atlas bind group a text draw samples: the embedded atlas (nearest) for `None`, else the
    /// face's atlas image — linear for an SDF face, which the shader thresholds, nearest for a bitmap.
    fn font_bind_group(
        &self,
        device: &wgpu::Device,
        font: Option<FontDraw>,
        textures: &[GpuTexture],
    ) -> wgpu::BindGroup {
        let (view, sampler) = match font {
            None => (&self.atlas.view, &self.nearest_sampler),
            Some(f) => (
                &textures[f.texture].view,
                if f.sdf {
                    &self.linear_sampler
                } else {
                    &self.nearest_sampler
                },
            ),
        };
        self.texture_bind_group(device, LayoutId::Atlas, view, sampler)
    }

    /// Walks `scene.ui` **in its pinned order** (never re-sorting — it arrives ordered by
    /// `(order, EntityId)`), packing consecutive same-kind, same-texture runs into batches: a run of
    /// rects sharing one texture becomes one instanced draw; a run of text runs becomes one glyph
    /// vertex buffer. A kind change (or a rect texture change) closes the batch, so a rect between two
    /// texts is three draws — correctness of draw order beats batch size (`Plan/phase-14-ui.md`
    /// decision 4).
    fn build_ui_batches(
        &self,
        ui: &[UiInstance],
        device: &wgpu::Device,
        textures: &[GpuTexture],
        views: &[wgpu::TextureView],
    ) -> Vec<UiBatch> {
        let mut batches = Vec::new();
        let mut i = 0;
        while i < ui.len() {
            match &ui[i] {
                UiInstance::Rect { texture, view, .. } => {
                    let source = (*texture, *view);
                    let mut raws = Vec::new();
                    while let Some(UiInstance::Rect {
                        rect_px,
                        texture,
                        color,
                        uv,
                        clip,
                        view,
                        rotation,
                    }) = ui.get(i)
                    {
                        if (*texture, *view) != source {
                            break;
                        }
                        let [clip_a, clip_b, clip_r, clip_t] = ui_clip_raw(clip);
                        raws.push(UiRectInstanceRaw {
                            rect: *rect_px,
                            color: *color,
                            uv: *uv,
                            clip_a,
                            clip_b,
                            clip_r,
                            clip_t,
                            rot: ui_rotation_raw(rotation),
                        });
                        i += 1;
                    }
                    let buffer = init_buffer(
                        device,
                        wgpu::BufferUsages::VERTEX,
                        bytemuck::cast_slice(&raws),
                    );
                    let image = match source {
                        (_, Some(v)) => {
                            debug_assert!(
                                (v as usize) < views.len(),
                                "a view rect names a rendered view"
                            );
                            &views[v as usize]
                        }
                        (Some(idx), None) => &textures[idx].view,
                        (None, None) => &self.white.view,
                    };
                    let tex_bg = self.texture_bind_group(
                        device,
                        LayoutId::Rect,
                        image,
                        &self.nearest_sampler,
                    );
                    batches.push(UiBatch::Rects {
                        tex_bg,
                        instances: buffer,
                        count: raws.len() as u32,
                    });
                }
                UiInstance::Shape { .. } => {
                    let mut raws = Vec::new();
                    while let Some(UiInstance::Shape {
                        origin_px,
                        geometry,
                        fill,
                        stroke,
                        soft,
                        clip,
                        rotation,
                    }) = ui.get(i)
                    {
                        raws.push(ui_shape_raw(
                            *origin_px, geometry, *fill, *stroke, soft, clip, rotation,
                        ));
                        i += 1;
                    }
                    batches.push(UiBatch::Shapes {
                        instances: init_buffer(
                            device,
                            wgpu::BufferUsages::VERTEX,
                            bytemuck::cast_slice(&raws),
                        ),
                        count: raws.len() as u32,
                    });
                }
                UiInstance::Polygon { .. } => {
                    let mut verts: Vec<UiPolygonVertexRaw> = Vec::new();
                    while let Some(UiInstance::Polygon {
                        origin_px,
                        points,
                        closed,
                        triangles,
                        fill,
                        stroke,
                        soft,
                        clip,
                        rotation,
                    }) = ui.get(i)
                    {
                        let filled = fill.is_some() || soft.gradient.is_some();
                        // The halo goes first: the shape composes over it.
                        if let Some(glow) = &soft.glow {
                            match (filled, stroke) {
                                (true, _) => {
                                    let solid = stroke
                                        .filter(|s| s.dash.is_none())
                                        .map_or(0.0, |s| s.width_px.max(1.0) * 0.5);
                                    push_ui_fill_glow(
                                        &mut verts, *origin_px, points, triangles, soft, glow,
                                        solid, clip, rotation,
                                    );
                                }
                                (false, Some(stroke)) => push_ui_stroke_glow(
                                    &mut verts, *origin_px, points, *closed, stroke, glow, clip,
                                    rotation,
                                ),
                                (false, None) => {}
                            }
                        }
                        if filled {
                            push_ui_polygon_verts(
                                &mut verts,
                                *origin_px,
                                points,
                                triangles,
                                fill.unwrap_or([0.0; 4]),
                                soft,
                                clip,
                                rotation,
                            );
                        }
                        // A transparent stroke is only there to glow.
                        if let Some(stroke) = stroke.as_ref().filter(|s| s.color[3] > 0.0) {
                            push_ui_stroke_verts(
                                &mut verts, *origin_px, points, *closed, stroke, soft, clip,
                                rotation,
                            );
                        }
                        i += 1;
                    }
                    if verts.is_empty() {
                        continue;
                    }
                    batches.push(UiBatch::Polygons {
                        verts: init_buffer(
                            device,
                            wgpu::BufferUsages::VERTEX,
                            bytemuck::cast_slice(&verts),
                        ),
                        count: verts.len() as u32,
                    });
                }
                UiInstance::Text { font, .. } => {
                    let face = *font;
                    let sdf_spread = sdf_attr(face);
                    let mut verts: Vec<UiTextVertexRaw> = Vec::new();
                    let mut soft: Vec<std::ops::Range<u32>> = Vec::new();
                    let (atlas_dims, spread_px) = match face {
                        None => ([self.atlas.texture.width(), self.atlas.texture.height()], 0),
                        Some(f) => {
                            let t = &textures[f.texture].texture;
                            ([t.width(), t.height()], f.spread_px)
                        }
                    };
                    while let Some(UiInstance::Text {
                        color,
                        quads,
                        font,
                        clip,
                        outline,
                        shadow,
                        rotation,
                        ..
                    }) = ui.get(i)
                    {
                        if *font != face {
                            break;
                        }
                        let start = verts.len();
                        let soft_verts = push_ui_text_verts(
                            &mut verts,
                            quads,
                            *color,
                            sdf_spread,
                            clip,
                            rotation,
                            outline.as_ref().map(|o| (o, spread_px, atlas_dims)),
                            shadow.as_ref(),
                        );
                        if soft_verts > 0 {
                            let range = start as u32..(start + soft_verts) as u32;
                            match soft.last_mut() {
                                Some(last) if last.end == range.start => last.end = range.end,
                                _ => soft.push(range),
                            }
                        }
                        i += 1;
                    }
                    // A run of only empty/blank strings produces no vertices — nothing to draw.
                    if verts.is_empty() {
                        continue;
                    }
                    let buffer = init_buffer(
                        device,
                        wgpu::BufferUsages::VERTEX,
                        bytemuck::cast_slice(&verts),
                    );
                    batches.push(UiBatch::Text {
                        tex_bg: self.font_bind_group(device, face, textures),
                        verts: buffer,
                        count: verts.len() as u32,
                        soft,
                    });
                }
            }
        }
        batches
    }

    /// A `{texture, sampler}` bind group against one of the generated texture+sampler layouts. The
    /// four such layouts (`sprite`/`atlas`/`rect`/`src`) are structurally identical but distinct by
    /// name (decision 13); the caller names the one matching the pipeline the group will feed. The
    /// texture/sampler bindings sit at 0/1 in every one of them, so the entries use literal slots.
    fn texture_bind_group(
        &self,
        device: &wgpu::Device,
        layout: LayoutId,
        view: &wgpu::TextureView,
        sampler: &wgpu::Sampler,
    ) -> wgpu::BindGroup {
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("ludion texture bind group"),
            layout: self.layouts.get(layout),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(sampler),
                },
            ],
        })
    }

    /// The particle group-3 bind group: the sheet texture and its sampler, then the depth the soft
    /// fade samples and the [`ParticleView`] uniform that decodes it.
    fn particle_bind_group(
        &self,
        device: &wgpu::Device,
        view: &wgpu::TextureView,
        sampler: &wgpu::Sampler,
        depth_view: &wgpu::TextureView,
        view_buf: &wgpu::Buffer,
    ) -> wgpu::BindGroup {
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("ludion particle bind group"),
            layout: self.layouts.get(LayoutId::ParticleTex),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: PARTICLE_TEX_BINDING,
                    resource: wgpu::BindingResource::TextureView(view),
                },
                wgpu::BindGroupEntry {
                    binding: PARTICLE_SAMPLER_BINDING,
                    resource: wgpu::BindingResource::Sampler(sampler),
                },
                wgpu::BindGroupEntry {
                    binding: PARTICLE_DEPTH_BINDING,
                    resource: wgpu::BindingResource::TextureView(depth_view),
                },
                wgpu::BindGroupEntry {
                    binding: PARTICLE_VIEW_BINDING,
                    resource: view_buf.as_entire_binding(),
                },
            ],
        })
    }

    /// The mesh group-2 sun bind group: the [`Sun`] uniform, the shadow map (`shadow_view` — the
    /// graph's `shadow_map` on a sun frame, the 1×1 fallback otherwise), and the comparison sampler,
    /// then the local-light shadow atlas (`local_atlas`, likewise a graph transient or the fallback)
    /// with its view and per-light arrays. Rebuilt per scene pass because both views are graph
    /// transients resolved at record time.
    fn sun_bind_group(
        &self,
        device: &wgpu::Device,
        sun_buf: &wgpu::Buffer,
        shadow_view: &wgpu::TextureView,
        local: (&wgpu::TextureView, &wgpu::Buffer, &wgpu::Buffer),
    ) -> wgpu::BindGroup {
        let (local_atlas, local_views, light_shadow) = local;
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("sun bind group"),
            layout: self.layouts.get(LayoutId::Sun),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: shader_gen::SUN_BINDING,
                    resource: sun_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: shader_gen::SHADOW_TEX_BINDING,
                    resource: wgpu::BindingResource::TextureView(shadow_view),
                },
                wgpu::BindGroupEntry {
                    binding: shader_gen::SHADOW_SAMP_BINDING,
                    resource: wgpu::BindingResource::Sampler(&self.comparison_sampler),
                },
                wgpu::BindGroupEntry {
                    binding: shader_gen::LOCAL_SHADOW_TEX_BINDING,
                    resource: wgpu::BindingResource::TextureView(local_atlas),
                },
                wgpu::BindGroupEntry {
                    binding: shader_gen::LOCAL_VIEWS_BINDING,
                    resource: local_views.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: shader_gen::LIGHT_SHADOW_BINDING,
                    resource: light_shadow.as_entire_binding(),
                },
            ],
        })
    }

    /// The mesh pass's group-3 environment bind group: the resolved irradiance/specular cubes, the
    /// BRDF LUT, the linear env sampler, the `EnvParams` uniform, the blurred ambient-occlusion
    /// factor, and the baked sky-visibility probe volume. On an env-less frame [`ResolvedEnv`]
    /// carries the fallback cubes and a zero flag, so the shader takes its flat path; on an AO-less
    /// frame `ao` is `[0, 0, 0, 0]` and `ao_view` the 1×1 fallback, so the AO sample never happens;
    /// on a frame with no `GiVolume` [`ResolvedGi`] carries the 1×1×1 fallback volumes and a zero
    /// flag, so the sky-visibility branch is not taken.
    ///
    /// [`GiStrengths`] carries the two authored gains: `sky_visibility` rides `EnvParams.params.w`,
    /// the lane that was pad, and `bounce` rides `EnvParams.gi_bounce.x`, which had no spare lane and
    /// so grew the struct by one `vec4` (64 → 80 bytes). `bounce` is also the shader's own gate for
    /// the three bounce volumes bound beside `gi.probes` (the 1×1×1 fallbacks on a frame that baked
    /// no bounce).
    ///
    /// `wet` picks the layout: the mesh pipelines' carries the `rain_occlusion` map (the frame's wetness
    /// on a rain frame's scene pass, else the 1×1 fallback depth and `wet = 0`, so the shader never reads
    /// it); the lit decal pass's has no map slot.
    ///
    /// `gi_dyn` is the graph's injected volume on a frame that ran the `gi_inject` pass and `None`
    /// otherwise — one `Option` rather than a view and a flag that could disagree. It resolves here
    /// to the renderer's 1×1×1 fallback plus a zero `gi_bounce.y`, a lane that was reserved and
    /// written zero, so the uniform does not grow at all. The dynamic term deliberately has no
    /// strength of its own: it is scaled by the same authored `bounce` as its baked sibling.
    ///
    /// Built at *record* time rather than in [`Renderer::prepare_frame`] because `ao_view` is a graph
    /// transient the executor only resolves when it hands the scene pass over — the same reason
    /// [`Renderer::sun_bind_group`] is built there.
    #[allow(clippy::too_many_arguments)]
    fn env_bind_group(
        &self,
        device: &wgpu::Device,
        env: &ResolvedEnv,
        ao: [f32; 4],
        ao_view: &wgpu::TextureView,
        gi: &ResolvedGi,
        gi_dyn: Option<&wgpu::TextureView>,
        gi_strengths: GiStrengths,
        wet: WetInput<'_>,
        reflections: blended::BlendReflections<'_>,
    ) -> wgpu::BindGroup {
        let mut params = env.params;
        params[3] = gi_strengths.sky_visibility;
        let gi_dyn_view = gi_dyn.unwrap_or_else(|| self.gi_inject.fallback());
        let gi_dyn_l1_view = self.gi_inject.l1_view(gi_dyn.is_some());
        let params = EnvParams {
            params,
            ao,
            gi_origin: gi.origin,
            gi_scale: gi.scale,
            gi_bounce: [
                gi_strengths.bounce,
                if gi_dyn.is_some() { 1.0 } else { 0.0 },
                0.0,
                0.0,
            ],
            wet_view: wet.wet_frame().map_or([[0.0; 4]; 4], |w| w.view),
            wet: wet.frame().map_or([0.0; 4], |(_, w)| {
                [w.wetness, 1.0, w.half_extent, f32::from(w.debug)]
            }),
            ripple: wet.wet_frame().map_or([0.0; 4], |w| w.ripple),
            ripple_lattice: wet.wet_frame().map_or([0.0; 4], |w| w.ripple_lattice),
            clouds: env.overcast,
        };
        let params_buf = init_buffer(
            device,
            wgpu::BufferUsages::UNIFORM,
            bytemuck::bytes_of(&params),
        );
        let mut entries = vec![
            wgpu::BindGroupEntry {
                binding: IRRADIANCE_TEX_BINDING,
                resource: wgpu::BindingResource::TextureView(&env.irradiance),
            },
            wgpu::BindGroupEntry {
                binding: shader_gen::ENV_BRDF_LUT_BINDING,
                resource: wgpu::BindingResource::TextureView(&env.brdf),
            },
            wgpu::BindGroupEntry {
                binding: ENV_SAMP_BINDING,
                resource: wgpu::BindingResource::Sampler(&self.linear_sampler),
            },
            wgpu::BindGroupEntry {
                binding: ENV_BINDING,
                resource: params_buf.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: shader_gen::AO_TEX_BINDING,
                resource: wgpu::BindingResource::TextureView(ao_view),
            },
            wgpu::BindGroupEntry {
                binding: shader_gen::GI_TEX_BINDING,
                resource: wgpu::BindingResource::TextureView(&gi.probes),
            },
            wgpu::BindGroupEntry {
                binding: shader_gen::GI_BOUNCE_R_BINDING,
                resource: wgpu::BindingResource::TextureView(&gi.bounce[0]),
            },
            wgpu::BindGroupEntry {
                binding: shader_gen::GI_BOUNCE_G_BINDING,
                resource: wgpu::BindingResource::TextureView(&gi.bounce[1]),
            },
            wgpu::BindGroupEntry {
                binding: shader_gen::GI_BOUNCE_B_BINDING,
                resource: wgpu::BindingResource::TextureView(&gi.bounce[2]),
            },
            wgpu::BindGroupEntry {
                binding: shader_gen::GI_DYN_TEX_BINDING,
                resource: wgpu::BindingResource::TextureView(gi_dyn_view),
            },
            wgpu::BindGroupEntry {
                binding: shader_gen::GI_DYN_L1_TEX_BINDING,
                resource: wgpu::BindingResource::TextureView(&gi_dyn_l1_view),
            },
        ];
        if let WetInput::Mesh(frame) = wet {
            entries.push(wgpu::BindGroupEntry {
                binding: shader_gen::WET_MAP_BINDING,
                resource: wgpu::BindingResource::TextureView(
                    frame.map_or(&self.fallback_shadow.view, |(view, _)| view),
                ),
            });
            entries.extend([
                wgpu::BindGroupEntry {
                    binding: shader_gen::BLEND_SKY_CUBE_BINDING,
                    resource: wgpu::BindingResource::TextureView(reflections.sky),
                },
                wgpu::BindGroupEntry {
                    binding: shader_gen::BLEND_PROBE_CUBES_BINDING,
                    resource: wgpu::BindingResource::TextureView(reflections.probe_cubes),
                },
                wgpu::BindGroupEntry {
                    binding: shader_gen::BLEND_PROBE_EMISSIVE_BINDING,
                    resource: wgpu::BindingResource::TextureView(reflections.probe_emissive),
                },
                wgpu::BindGroupEntry {
                    binding: shader_gen::BLEND_PROBE_SUNLIGHT_BINDING,
                    resource: wgpu::BindingResource::TextureView(reflections.probe_sunlight),
                },
                wgpu::BindGroupEntry {
                    binding: shader_gen::BLEND_PROBE_LIVE_BINDING,
                    resource: wgpu::BindingResource::TextureView(reflections.probe_live),
                },
                wgpu::BindGroupEntry {
                    binding: shader_gen::BLEND_PROBE_LIST_BINDING,
                    resource: reflections.probe_list.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: shader_gen::BLEND_PROBE_MASK_BINDING,
                    resource: reflections.probe_mask.as_entire_binding(),
                },
            ]);
        }
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("env bind group"),
            layout: self.layouts.get(match wet {
                WetInput::Decal(_) => LayoutId::Env,
                WetInput::Mesh(_) => LayoutId::EnvWet,
            }),
            entries: &entries,
        })
    }

    /// The sky pass's bind group: the [`Sky`] uniform (inverse view-projection + camera position +
    /// gradient colors + optional sun/moon disc). The disc direction comes from the scene's sun (none
    /// ⇒ no disc regardless of the authored size), never double-counted in the IBL prefilter.
    fn sky_bind_group(
        &self,
        device: &wgpu::Device,
        scene: &RenderScene,
        sky: &FrameSky,
        env: &EnvironmentData,
        horizon: f32,
    ) -> wgpu::BindGroup {
        let mut inv_view_proj = scene.depth_view_proj().inverse();
        let mut cam_pos = scene.camera.position;
        let [cloud_shape, mut cloud_look] = scene.cloud_lanes();
        // The sky reads its eye and layer heights as altitudes, so they are raised to world height.
        if scene.origin.y != 0.0 {
            cam_pos.y += scene.origin.y;
            inv_view_proj = sky_ray_matrix(inv_view_proj, scene.camera.position, cam_pos);
            cloud_look[1] += scene.origin.y;
        }
        // Disc only when a sun is present AND a size is authored; direction points toward the sun.
        let (sun_dir, has_disc) = match &scene.sun {
            Some(s) => (
                -s.direction,
                // A body on the sun takes the disc's place.
                f32::from(env.sun_disc_size > 0.0 && !scene.sky_bodies.iter().any(|b| b.on_sun)),
            ),
            None => (Vec3::Z, 0.0),
        };
        let cloud_color = sky.clouds.map_or([0.0; 3], |c| c.color);
        // The atmosphere's shaders apply the air themselves, so they take the sun above it.
        let cloud_sun = scene.sun.map_or([0.0; 4], |s| {
            let above_air = match sky.mode {
                SkyMode::Atmosphere { sun } => sun,
                SkyMode::Gradient => s.color,
            };
            above_air.extend(1.0).to_array()
        });
        let cos_half = (env.sun_disc_size * 0.5).to_radians().cos();
        let mut far = crate::star_field_lanes(sky.stars.as_ref(), sky.nebula.as_ref());
        far.seeds[2] = scene.sky_bodies.len().min(crate::MAX_SKY_BODIES) as u32;
        // Bodies take the sun above the air, which the gradient fallback finds in the scene's sky.
        let above = scene.sun.map(|s| match scene.sky {
            SkyMode::Atmosphere { sun } => sun,
            SkyMode::Gradient => s.color,
        });
        // Without the sun the gradient is drawn, whatever the scene's sky.
        let under_air = matches!(scene.sky, SkyMode::Atmosphere { .. }) && scene.sun.is_some();
        let bodies = crate::sky_body_lanes(&scene.sky_bodies, above, under_air, |to_body_y| {
            if sky.from_air {
                air::body_light(&Air::EARTH, to_body_y)
            } else {
                Vec3::ONE
            }
        });
        let rgb = |c: [f32; 3]| [c[0], c[1], c[2], 0.0];
        // The view without its translation, so the far field's ray never sees the camera's position.
        let mut view_rotation = scene.camera.view;
        view_rotation.w_axis = Vec4::W;
        let far_inv_view_proj = (scene.camera.projection * view_rotation).inverse();
        let sky = Sky {
            inv_view_proj: inv_view_proj.to_cols_array_2d(),
            cam_pos: cam_pos.extend(1.0).to_array(),
            zenith: rgb(env.sky_zenith),
            horizon: rgb(env.sky_horizon),
            ground: rgb(env.sky_ground),
            sun_dir: [sun_dir.x, sun_dir.y, sun_dir.z, cos_half],
            disc: [
                env.sun_disc_intensity,
                has_disc,
                // 0 the authored gradient, 1 the atmosphere, -1 the gradient computed from it
                if sky.from_air {
                    -1.0
                } else {
                    f32::from(u8::from(
                        matches!(sky.mode, SkyMode::Atmosphere { .. }) && scene.sun.is_some(),
                    ))
                },
                horizon,
            ],
            view_forward: scene.camera.view_forward_lane(),
            cloud_shape,
            cloud_look,
            cloud_color: rgb(cloud_color),
            cloud_sun,
            stars: far.stars,
            nebula_a: far.nebula_a,
            nebula_b: far.nebula_b,
            far_seed: far.seeds,
            far_inv_view_proj: far_inv_view_proj.to_cols_array_2d(),
            bodies,
        };
        let sky_buf = init_buffer(
            device,
            wgpu::BufferUsages::UNIFORM,
            bytemuck::bytes_of(&sky),
        );
        uniform_bind_group(device, self.layouts.get(LayoutId::Sky), &sky_buf)
    }
}

/// The sky one frame draws ([`Renderer::frame_sky`]).
struct FrameSky {
    mode: SkyMode,
    environment: Option<EnvironmentData>,
    /// The gradient's colours are the atmosphere's for this sun, not the authored ones.
    from_air: bool,
    /// The cloud layer with the colour it has under this sun.
    clouds: Option<CloudData>,
    /// The stars and the nebula as bright as they show against this sky.
    stars: Option<StarsData>,
    nebula: Option<NebulaData>,
    /// The post settings, with the haze taking the clouds drawn over the sky.
    post: PostData,
}

/// The height between the horizon (0) and the zenith (1) at which the authored gradient stands for
/// the whole night sky, the slab march's.
const NIGHT_MEAN_HEIGHT: f32 = 0.45;

/// A cloud layer's colour under the atmosphere: `color` is its colour with the sun overhead, `share`
/// ([`AirLight::clouds`]) takes it down with the sun, and the authored night sky is its floor.
fn live_cloud_colour(
    color: [f32; 3],
    share: [f32; 3],
    env: &EnvironmentData,
    night: f32,
) -> [f32; 3] {
    let t = NIGHT_MEAN_HEIGHT.sqrt();
    std::array::from_fn(|c| {
        let floor = env.sky_horizon[c] + (env.sky_zenith[c] - env.sky_horizon[c]) * t;
        color[c] * share[c] + floor * night
    })
}

/// `post` with the sky's share of the haze mixed toward the clouds' colour by their `cover`, as the
/// drawn sky is at the horizon:
/// `mix(fog_color', sky, fog_sky') = mix(fog_color, mix(sky, colour, cover), fog_sky)`.
fn haze_under_clouds(post: PostData, cover: f32, colour: [f32; 3]) -> PostData {
    let (s, w) = (post.fog_sky, cover);
    if s * w <= 0.0 {
        return post;
    }
    let k = 1.0 - s * (1.0 - w);
    PostData {
        fog_color: std::array::from_fn(|c| (post.fog_color[c] * (1.0 - s) + colour[c] * s * w) / k),
        fog_sky: s * (1.0 - w),
        ..post
    }
}

/// The stars as they show against a sky whose zenith is `zenith`; `None` once they do not.
fn faded_stars(stars: StarsData, zenith: [f32; 3]) -> Option<StarsData> {
    let share = air::far_share(zenith, stars.brightness);
    (share > 0.0).then_some(StarsData {
        brightness: stars.brightness * share,
        ..stars
    })
}

/// [`faded_stars`] for the nebula, by the brightest channel of its two colours.
fn faded_nebula(nebula: NebulaData, zenith: [f32; 3]) -> Option<NebulaData> {
    let brightest = nebula.colors.iter().flatten().copied().fold(0.0, f32::max);
    let share = air::far_share(zenith, brightest);
    (share > 0.0).then(|| NebulaData {
        colors: nebula.colors.map(|colour| colour.map(|c| c * share)),
        ..nebula
    })
}

/// Whether the sky's light has a share of the fog.
fn sky_shares_fog(scene: &RenderScene) -> bool {
    let post = scene.post.unwrap_or_default();
    post.fog_density > 0.0 && post.fog_sky > 0.0
}

/// The matrix a sky shader unprojects its far plane through when its eye is at `eye` and `inv` was
/// made for an eye at `cam`: every pixel keeps its direction. The ray is 1e6 long, because the shader
/// recovers it by subtracting the eye, which may be tens of kilometres up.
fn sky_ray_matrix(inv: Mat4, cam: Vec3, eye: Vec3) -> Mat4 {
    let ray = |column: Vec4| column.truncate() - column.w * cam;
    let centre = ray(inv.z_axis + inv.w_axis);
    let k = 1.0e6 / centre.length();
    Mat4::from_cols(
        (k * ray(inv.x_axis)).extend(0.0),
        (k * ray(inv.y_axis)).extend(0.0),
        Vec4::ZERO,
        (eye + k * centre).extend(1.0),
    )
}

/// The view-space depth of a world point (its z in the camera's view space).
fn view_depth(view: &Mat4, center: Vec3) -> f32 {
    (*view * center.extend(1.0)).z
}

/// Packs the scene's sun into the mesh group-2 [`Sun`] uniform, or a fully-zeroed one when the scene
/// has none. A zeroed `Sun` has zero `color` (so the mesh shader's sun term contributes nothing) and
/// a zero `light_space` (so `sun_shadow`'s `clip.w == 0` early-out never samples the shadow map) —
/// the render-inert sunless path. `direction.w` carries the shadow bias.
///
/// `shadowed` is whether this frame's graph declared a shadow map at all. A sun whose shadows this
/// machine's quality masks off keeps its colour and direction and loses only `light_space`, which is
/// the whole of "the sun still lights the scene, it just casts nothing": the same early-out a
/// sunless frame takes, reached for a different reason. Without it the mesh pass would compare
/// against the 1×1 fallback depth and shadow the world solid.
///
/// `pcf` and the two PCSS tap counts ride along on every frame, sunless ones included, so the uniform
/// has one shape and none can be left at zero on a path that later grows a sun.
///
/// A shadowed sun with an angular radius θ also gets the penumbra growth `cascade_params[i].w` per
/// cascade and `penumbra_anchored` for the anchored map: texels of that map per unit of light-NDC
/// depth, `depth_range · tan θ / texel`. A zero θ or an unshadowed frame leaves every one exactly 0.0,
/// which is the shader's gate for the untouched PCF loops.
///
/// `lanes` are the fitted cascades; a frame that draws no shadow map takes none of them, so the
/// shader never samples the fallback depth through a cascade either.
fn build_sun(
    scene: &RenderScene,
    shadowed: bool,
    params: &QualityParams,
    lanes: &SunCascadeLanes,
) -> Sun {
    let [cloud_shape, cloud_look] = scene.cloud_lanes();
    match &scene.sun {
        Some(s) => {
            let mut lanes = if shadowed {
                *lanes
            } else {
                SunCascadeLanes::default()
            };
            let tan = if shadowed {
                s.angular_radius.tan()
            } else {
                0.0
            };
            for i in 0..lanes.count as usize {
                lanes.params[i][3] = lanes.depth_range[i] * tan / lanes.texel[i];
            }
            let penumbra_anchored = if shadowed && tan > 0.0 {
                let metres_per_depth = 1.0 / s.light_space.row(2).truncate().length();
                let metres_per_ndc = 2.0 / s.light_space.row(0).truncate().length();
                metres_per_depth * tan / (metres_per_ndc / params.shadow_map_size as f32)
            } else {
                0.0
            };
            Sun {
                light_space: match shadowed {
                    true => s.light_space.to_cols_array_2d(),
                    false => [[0.0; 4]; 4],
                },
                direction: [s.direction.x, s.direction.y, s.direction.z, s.bias],
                color: [s.color.x, s.color.y, s.color.z, 0.0],
                pcf: params.pcf,
                disc_sin: s.angular_radius.sin(),
                disc_cos: s.angular_radius.cos(),
                disc_spread: 0.5 * s.angular_radius.tan(),
                cascade_space: lanes.space,
                cascade_rect: lanes.rect,
                cascade_params: lanes.params,
                view_depth: lanes.view_depth,
                cascade_count: lanes.count,
                pcss_blocker_taps: params.pcss_blocker_taps,
                pcss_filter_taps: params.pcss_filter_taps,
                penumbra_anchored,
                cloud_shape,
                cloud_look,
            }
        }
        None => Sun {
            pcf: params.pcf,
            pcss_blocker_taps: params.pcss_blocker_taps,
            pcss_filter_taps: params.pcss_filter_taps,
            cloud_shape,
            cloud_look,
            ..Sun::zeroed()
        },
    }
}

/// Whether the scene pass tints by cascade: the `sun_cascades` view is asked, the frame has a sun
/// and a shadow map, and cascades are fitted ([`build_sun`] packs no lanes otherwise).
fn sun_cascade_view(scene: &RenderScene, shadowed: bool, lanes: &SunCascadeLanes) -> bool {
    scene.debug_view == Some(crate::DebugView::SunCascades)
        && scene.sun.is_some()
        && shadowed
        && lanes.count > 0
}

/// The sun's fitted cascades as the shader lanes of the mesh `Sun` and the `Shafts` uniforms. Slots
/// `count..` and a frame without a fit are all zero, which the shaders read as "use the anchored map".
#[derive(Clone, Copy, Default, Debug, PartialEq)]
struct SunCascadeLanes {
    count: u32,
    space: [[[f32; 4]; 4]; 4],
    /// Per cascade: the tile's UV origin and UV size in the atlas.
    rect: [[f32; 4]; 4],
    /// Per cascade: near view depth, far view depth, depth bias in the cascade's light-NDC.
    params: [[f32; 4]; 4],
    /// Per cascade: world metres per shadow texel and per unit of light-NDC depth. Kept out of
    /// `params`, which also fills the `Shafts` uniform; [`build_sun`] folds them into `params[i].w`.
    texel: [f32; 4],
    depth_range: [f32; 4],
    /// `dot(xyz, p) + w` is a world point's view depth.
    view_depth: [f32; 4],
}

/// Packs `fit` for the shaders. The authored bias is a world length held at the same number of
/// texels in every cascade: it is recovered from `SunData::bias` (authored world bias over the
/// depth range, at the 2048² anchored box), rescaled by the cascade's texel against
/// [`SUN_CASCADE_BIAS_TEXEL`], then converted to the cascade's own depth range. `view` supplies the
/// view depth, which is the fit's own `-z_view` for a perspective and an orthographic camera alike.
fn sun_cascade_lanes(
    fit: Option<&SunCascades>,
    sun: &crate::scene::SunData,
    view: Mat4,
) -> SunCascadeLanes {
    let (Some(fit), Some(config)) = (fit, sun.cascades) else {
        return SunCascadeLanes::default();
    };
    let bias_world = sun.bias * (config.shadow_far - config.shadow_near);
    let (columns, rows) = sun_atlas_grid(fit.count);
    let mut lanes = SunCascadeLanes {
        count: fit.count,
        view_depth: (-view.row(2)).to_array(),
        ..SunCascadeLanes::default()
    };
    for (index, cascade) in fit.cascades[..fit.count as usize].iter().enumerate() {
        let (column, row) = sun_atlas_tile(fit.count, index as u32);
        lanes.space[index] = cascade.light_space.to_cols_array_2d();
        lanes.rect[index] = [
            column as f32 / columns as f32,
            row as f32 / rows as f32,
            1.0 / columns as f32,
            1.0 / rows as f32,
        ];
        let bias_ndc = bias_world * (cascade.texel / SUN_CASCADE_BIAS_TEXEL) / cascade.depth_range;
        lanes.params[index] = [cascade.near, cascade.far, bias_ndc, 0.0];
        lanes.texel[index] = cascade.texel;
        lanes.depth_range[index] = cascade.depth_range;
    }
    lanes
}

/// One planned local shadow view as the mesh shader's [`shader_gen::LocalView`]. `views_of_light` is
/// how many views the light has (1 for a spot, 6 for a cube), which the shader reads to pick a face.
///
/// The bias is authored in world units at the FULL atlas size and grows with the texel, as the sun's
/// does. `params.y` is the world size of one tile texel per unit of distance, `2·tan(fov/2) / size`:
/// the projection's `[1][1]` is `1 / tan(fov/2)`, and a unit-scaled view rotation leaves it as the
/// length of `light_space`'s second row.
fn local_view_gpu(
    view: &LocalShadowView,
    atlas_edge: u32,
    views_of_light: u32,
) -> shader_gen::LocalView {
    let edge = atlas_edge as f32;
    let rect = view.rect;
    let tan_half_fov = 1.0 / view.light_space.row(1).truncate().length();
    shader_gen::LocalView {
        light_space: view.light_space.to_cols_array_2d(),
        rect: [
            rect.x as f32 / edge,
            rect.y as f32 / edge,
            rect.size as f32 / edge,
            1.0 / edge,
        ],
        params: [
            view.bias * (QualityParams::FULL.local_shadow_atlas_size as f32 / edge),
            2.0 * tan_half_fov / rect.size as f32,
            views_of_light as f32,
            view.strength,
        ],
    }
}

/// The mesh shader's two local-shadow arrays for a frame: every planned view, and per light-list entry
/// the index of its first view (`UNSHADOWED` for none). Neither is ever empty, so the storage
/// bindings are always valid and the shader never relies on out-of-bounds reads: a frame with no
/// plan gets one zeroed view and `max(1, light_count)` unshadowed entries.
fn local_shadow_tables(
    plan: Option<&LocalShadowPlan>,
    light_count: usize,
) -> (Vec<shader_gen::LocalView>, Vec<u32>) {
    let Some(plan) = plan else {
        return (
            vec![shader_gen::LocalView::zeroed()],
            vec![UNSHADOWED; light_count.max(1)],
        );
    };
    let views = plan
        .views
        .iter()
        .map(|view| {
            let of_light = plan.views.iter().filter(|v| v.light == view.light).count();
            local_view_gpu(view, plan.stats.atlas_edge, of_light as u32)
        })
        .collect();
    let mut first = plan.light_first_view.clone();
    if first.is_empty() {
        first.push(UNSHADOWED);
    }
    (views, first)
}

// --- Per-frame draw records ----------------------------------------------------------------------

/// Which shadow caster pipeline a draw records with: the depth-only [`ShaderId::Shadow`] or the
/// cutout [`ShaderId::ShadowCutout`], each in the draw's [`MeshVariant`]. The default is the
/// pipeline every caster pass binds first.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
struct CasterPipeline {
    variant: MeshVariant,
    cutout: bool,
}

/// The frame's decals as the two decal passes consume them: packed instances, the receiver lists, and
/// the draws with their maps resolved. The `lit_` fields are the lit pass's (`alpha`, `coat`), the
/// others the projector's (`multiply`, `add`).
#[derive(Default)]
struct DecalFrame {
    instances: Vec<shader_gen::ProjectorDecal>,
    receiver_ids: Vec<u32>,
    draws: Vec<DecalDraw>,
    lit_instances: Vec<shader_gen::ProjectorDecal>,
    lit_receiver_ids: Vec<u32>,
    lit_draws: Vec<DecalDraw>,
    /// The meshes the receiver-id pass redraws: the union of every decal's receiver list.
    receivers: Vec<u32>,
}

/// One decal batch: a run of consecutive decals with one blend and one set of maps.
struct DecalDraw {
    blend: ProjectorBlend,
    range: std::ops::Range<u32>,
    /// The cached base-colour map and its wrap, `None` for the white default.
    map: Option<(GpuTexture, TextureWrap)>,
    /// The normal map, for a lit batch; `None` binds the default (the instance's flag says it is off).
    normal: Option<(GpuTexture, TextureWrap)>,
    /// The metallic-roughness map, for a lit batch; `None` binds white, exact as factors.
    metallic_roughness: Option<(GpuTexture, TextureWrap)>,
}

struct SpriteDraw {
    layer: i16,
    tex_bg: wgpu::BindGroup,
    /// The frame's one sprite buffer; this batch is `range` of it.
    instances: wgpu::Buffer,
    range: std::ops::Range<wgpu::BufferAddress>,
    count: u32,
}

struct TextDraw {
    tex_bg: wgpu::BindGroup,
    verts: wgpu::Buffer,
    count: u32,
}

/// The scene's ground markers: one instance buffer, as they share a pipeline and carry no texture
/// to batch by, drawn as one range per layer.
struct GroundMarkerDraw {
    instances: wgpu::Buffer,
    /// Never empty; ascending by layer, the unlayered run first.
    runs: Vec<GroundMarkerRun>,
    /// Group 1: the visibility profiles of the clipped markers, or a 16-byte dummy when none is
    /// clipped (wgpu forbids a zero-size binding).
    profiles_bg: wgpu::BindGroup,
}

/// The instances of one layer within the marker buffer.
#[derive(Clone, Debug, PartialEq)]
struct GroundMarkerRun {
    layer: Option<i16>,
    range: std::ops::Range<u32>,
}

/// Stably sorts markers by layer, unlayered first, and splits them into one run per layer.
fn ground_marker_runs(
    markers: &[GroundMarkerInstance],
) -> (Vec<GroundMarkerInstance>, Vec<GroundMarkerRun>) {
    let mut sorted = markers.to_vec();
    sorted.sort_by_key(|marker| marker.layer);
    let mut runs: Vec<GroundMarkerRun> = Vec::new();
    for (i, marker) in (0u32..).zip(&sorted) {
        match runs.last_mut() {
            Some(run) if run.layer == marker.layer => run.range.end = i + 1,
            _ => runs.push(GroundMarkerRun {
                layer: marker.layer,
                range: i..i + 1,
            }),
        }
    }
    (sorted, runs)
}

/// One step of the sprite pass once markers take a place in it, each indexing its own list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LayerStep {
    Marker(usize),
    Sprite(usize),
}

/// Interleaves the layered marker runs with the sprite batches, both ascending by layer: a run goes
/// before the first batch at or above its layer, and what is left goes last. Unlayered runs are not
/// part of this order.
fn layer_order(
    runs: &[GroundMarkerRun],
    sprite_layers: impl IntoIterator<Item = i16>,
) -> Vec<LayerStep> {
    let mut steps = Vec::new();
    let mut pending = runs
        .iter()
        .enumerate()
        .filter_map(|(i, run)| run.layer.map(|layer| (i, layer)))
        .peekable();
    for (sprite, sprite_layer) in sprite_layers.into_iter().enumerate() {
        while let Some((run, _)) = pending.next_if(|&(_, layer)| layer <= sprite_layer) {
            steps.push(LayerStep::Marker(run));
        }
        steps.push(LayerStep::Sprite(sprite));
    }
    steps.extend(pending.map(|(run, _)| LayerStep::Marker(run)));
    steps
}

/// The scene's debug lines as one `LineList` draw: two vertices per segment.
struct DebugLineDraw {
    verts: wgpu::Buffer,
    count: u32,
}

/// Packs debug segments into their two-vertices-each upload form. Empty in, empty out — which
/// [`Renderer::build_debug_line_draw`] turns into no draw at all.
fn debug_line_raws(segments: &[DebugSegment]) -> Vec<DebugLineVertexRaw> {
    segments
        .iter()
        .flat_map(|segment| {
            [segment.a, segment.b].map(|position| DebugLineVertexRaw {
                position,
                color: segment.color,
            })
        })
        .collect()
}

/// Packs ground-marker instances into their upload form, collapsing each shape to the rounded-box
/// SDF's `(half-extent, corner radius)` pair.
///
/// A free function rather than a [`Renderer`] method because it needs no GPU: an empty slice packs
/// to an empty vector, which is what [`Renderer::build_ground_marker_draw`] turns into "no draw at
/// all", and both halves are testable without an adapter.
fn ground_marker_raws(markers: &[GroundMarkerInstance]) -> Vec<GroundMarkerInstanceRaw> {
    markers
        .iter()
        .map(|marker| {
            let (half_extent, radius) = marker.shape.rounded_box();
            let outer_profile = match marker.shape {
                crate::scene::GroundMarkerShape::Wedge { outer_profile, .. } => outer_profile,
                _ => None,
            };
            let (kind, wedge, extra) = match marker.shape {
                crate::scene::GroundMarkerShape::Wedge {
                    half_angle,
                    inner_radius,
                    fill,
                    grid_spacing,
                    inner_half_angle,
                    ..
                } => (
                    1.0,
                    [half_angle, inner_radius, fill.clamp(0.0, 1.0), grid_spacing],
                    [inner_half_angle.unwrap_or(-1.0), 0.0, 0.0, 0.0],
                ),
                crate::scene::GroundMarkerShape::Ring {
                    thickness,
                    fill,
                    dashes,
                    ..
                } => (
                    2.0,
                    [0.0; 4],
                    [thickness, fill.clamp(0.0, 1.0), dashes as f32, 0.0],
                ),
                _ => (0.0, [0.0; 4], [-1.0, 0.0, 0.0, 0.0]),
            };
            let style = marker.style;
            GroundMarkerInstanceRaw {
                model: marker.model.to_cols_array_2d(),
                color: marker.color,
                shape: [half_extent[0], half_extent[1], radius, kind],
                wedge,
                inner_color: marker.inner_color,
                style_a: [
                    style.outline_px,
                    if style.grid { style.grid_px } else { 0.0 },
                    style.grid_alpha,
                    style.interior_alpha,
                ],
                style_b: [
                    style.inner_alpha,
                    style.fill_alpha,
                    style.flicker,
                    (marker.flicker_seed & 0xFF_FFFF) as f32,
                ],
                extra,
                clip: [
                    marker.clip.map_or(-1.0, |at| at as f32),
                    outer_profile.map_or(-1.0, |at| at as f32),
                    0.0,
                    0.0,
                ],
            }
        })
        .collect()
}

/// The scene's particles as one instance buffer drawn in runs. The additive/alpha choice rides on
/// the instance, so a run breaks only where the sorted order changes texture, soft flag (each a
/// pipeline variant) or crosses into the viewmodel layer.
struct ParticleDraw {
    instances: wgpu::Buffer,
    /// Consecutive instance ranges covering the buffer in order.
    runs: Vec<ParticleRun>,
    /// Instances from `viewmodel_start` on are viewmodel-layer particles, drawn through the lens
    /// camera group after the world's; the instance count when there are none.
    viewmodel_start: u32,
    /// The soft fade's depth, which the transparents pass fills from `scene_depth` before it opens;
    /// `None` when no world particle fades softly.
    soft_depth: Option<wgpu::Texture>,
}

/// One texture's consecutive particles sharing a pipeline variant: an untextured run binds the white
/// texture.
struct ParticleRun {
    range: std::ops::Range<u32>,
    tex_bg: wgpu::BindGroup,
    variant: ParticleVariant,
}

/// Cuts the sorted particle order into draw runs: a run breaks where the texture or the soft flag
/// changes, and at the viewmodel boundary. Each run carries its texture and pipeline variant.
fn particle_runs(
    texs: &[Option<usize>],
    softs: &[bool],
    viewmodel_start: usize,
) -> Vec<(std::ops::Range<u32>, Option<usize>, ParticleVariant)> {
    let mut runs = Vec::new();
    let mut start = 0;
    while start < texs.len() {
        let key = (texs[start], softs[start]);
        let mut end = start + 1;
        while end < texs.len() && (texs[end], softs[end]) == key && end != viewmodel_start {
            end += 1;
        }
        let variant = ParticleVariant {
            textured: key.0.is_some(),
            soft: key.1,
        };
        runs.push((start as u32..end as u32, key.0, variant));
        start = end;
    }
    runs
}

/// The draw order of `sprites` under `view`: `layer` first (a higher layer draws in front), then
/// farthest (most negative view z) first within a layer, ties broken by scene order.
///
/// [`particle_order`] explains why the depth comparison is `total_cmp`. Each view depth is computed
/// once, into the sort key, rather than twice per comparison.
fn sprite_order(view: &Mat4, sprites: &[SpriteInstance]) -> Vec<usize> {
    let mut keyed: Vec<(i16, f32, usize)> = sprites
        .iter()
        .enumerate()
        .map(|(i, s)| (s.layer, view_depth(view, s.center), i))
        .collect();
    // The index makes every key distinct, so an unstable sort gives exactly the stable result.
    keyed.sort_unstable_by(|a, b| a.0.cmp(&b.0).then(a.1.total_cmp(&b.1)).then(a.2.cmp(&b.2)));
    keyed.into_iter().map(|(.., i)| i).collect()
}

/// The back-to-front draw order of `particles` under `view`: farthest (most negative view z) first,
/// ties broken by scene order.
///
/// A blended, depth-unwritten draw only composites correctly back-to-front, and the tie-break is
/// what makes the result a function of the scene alone rather than of the sort's internals.
///
/// The comparison is [`f32::total_cmp`] rather than a `partial_cmp` falling back to `Equal`, because
/// only the former is a *total* order: under the fallback a NaN depth compares equal to two finite
/// depths that compare unequal to each other, which is intransitive, and `sort_by` is entitled to
/// panic on that. `total_cmp` instead keeps the finite depths ordered among themselves and places a
/// NaN by its sign bit, so a NaN can land at either end, and which end differs by platform. That is
/// render-only: a NaN-depth quad has NaN vertices and draws nothing wherever it sorts.
fn particle_order(view: &Mat4, particles: &[ParticleInstance]) -> Vec<usize> {
    let mut keyed: Vec<(f32, usize)> = particles
        .iter()
        .enumerate()
        .map(|(i, p)| (view_depth(view, p.center), i))
        .collect();
    // The index makes every key distinct, so an unstable sort gives exactly the stable result.
    keyed.sort_unstable_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
    keyed.into_iter().map(|(_, i)| i).collect()
}

/// [`particle_raws_textured`] without the textures.
#[cfg(test)]
fn particle_raws(view: &Mat4, particles: &[ParticleInstance]) -> Vec<ParticleInstanceRaw> {
    particle_raws_textured(view, particles)
        .into_iter()
        .map(|(raw, _)| raw)
        .collect()
}

/// Sorts particles back-to-front and packs them into their upload form, each beside its texture so
/// draws can be cut into runs.
///
/// A free function rather than a [`Renderer`] method for the reason [`ground_marker_raws`] is one:
/// it needs no GPU, an empty slice packs to an empty vector — which is what
/// [`Renderer::build_particle_draw`] turns into no draw at all — and the sort is then testable
/// without an adapter.
fn particle_raws_textured(
    view: &Mat4,
    particles: &[ParticleInstance],
) -> Vec<(ParticleInstanceRaw, Option<usize>)> {
    particle_order(view, particles)
        .into_iter()
        .map(|i| {
            let p = &particles[i];
            let raw = ParticleInstanceRaw {
                center: p.center.to_array(),
                right: p.right.to_array(),
                up: p.up.to_array(),
                color: p.color,
                params: [
                    p.size,
                    p.softness,
                    if p.additive { 1.0 } else { 0.0 },
                    if p.lit { 1.0 } else { 0.0 },
                ],
                medium: p.medium,
                motion: [
                    p.streak.x,
                    p.streak.y,
                    p.streak.z,
                    if p.shadowed { 1.0 } else { 0.0 },
                ],
                uv: p.uv,
                extra: [
                    if p.texture.is_some() { 1.0 } else { 0.0 },
                    // A viewmodel particle draws through the lens depth slice and never fades.
                    if p.viewmodel { 0.0 } else { p.soft },
                    p.light_wrap,
                    0.0,
                ],
            };
            (raw, p.texture)
        })
        .collect()
}

/// [`particle_raws_textured`] with the viewmodel-layer particles packed after the world's, each
/// list sorted back-to-front on its own, split into raws and textures, and the index where the
/// viewmodel ones start. A scene with no flagged particle packs exactly the unsplit list and starts
/// them at `len`.
fn particle_raws_split(
    view: &Mat4,
    particles: &[ParticleInstance],
) -> (Vec<ParticleInstanceRaw>, Vec<Option<usize>>, usize) {
    let (packed, start) = if particles.iter().any(|p| p.viewmodel) {
        let (gun, world): (Vec<_>, Vec<_>) = particles.iter().copied().partition(|p| p.viewmodel);
        let mut packed = particle_raws_textured(view, &world);
        let start = packed.len();
        packed.extend(particle_raws_textured(view, &gun));
        (packed, start)
    } else {
        let packed = particle_raws_textured(view, particles);
        let len = packed.len();
        (packed, len)
    };
    let (raws, texs) = packed.into_iter().unzip();
    (raws, texs, start)
}

/// The scene's weapon trails as one non-instanced triangle-list draw: alpha and additive share the
/// pipeline, the choice riding on each vertex.
struct TrailDraw {
    verts: wgpu::Buffer,
    count: u32,
}

/// The trail draw, or `None` for a scene with no strip — the pass then records exactly the
/// pre-trail command stream.
fn build_trail_draw(scene: &RenderScene, device: &wgpu::Device) -> Option<TrailDraw> {
    let raws = trail_raws(&scene.camera.view, scene.camera.position, &scene.trails);
    if raws.is_empty() {
        return None;
    }
    Some(TrailDraw {
        verts: init_buffer(
            device,
            wgpu::BufferUsages::VERTEX,
            bytemuck::cast_slice(&raws),
        ),
        count: raws.len() as u32,
    })
}

/// Expands each strip's band ([`crate::trail::strip_vertices`], a ribbon facing `eye`), sorts the
/// bands back-to-front by the view depth of each head pair's midpoint (ties by scene order,
/// `total_cmp` as [`particle_order`]) and writes each as a triangle list: points `k` and `k + 1`
/// give `(tip_k, base_k, tip_k1)` and `(base_k, base_k1, tip_k1)`.
fn trail_raws(view: &Mat4, eye: Vec3, strips: &[TrailStrip]) -> Vec<TrailVertexRaw> {
    let right = Vec3::new(view.x_axis.x, view.y_axis.x, view.z_axis.x);
    let bands: Vec<Vec<crate::trail::TrailVertex>> = strips
        .iter()
        .map(|strip| {
            let mut band = Vec::new();
            crate::trail::strip_vertices(strip, eye, right, &mut band);
            band
        })
        .collect();
    let mut keyed: Vec<(f32, usize)> = bands
        .iter()
        .enumerate()
        .filter(|(_, band)| band.len() >= 4)
        .map(|(i, band)| {
            let head =
                (Vec3::from_array(band[0].position) + Vec3::from_array(band[1].position)) * 0.5;
            (view_depth(view, head), i)
        })
        .collect();
    keyed.sort_unstable_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
    let mut raws = Vec::new();
    for (_, i) in keyed {
        let strip = &strips[i];
        let additive = if strip.additive { 1.0 } else { 0.0 };
        let raw = |v: &crate::trail::TrailVertex| TrailVertexRaw {
            position: v.position,
            color: v.color,
            additive,
            medium: strip.medium,
        };
        for pair in bands[i].windows(4).step_by(2) {
            let [tip, base, tip1, base1] = [&pair[0], &pair[1], &pair[2], &pair[3]];
            raws.extend([tip, base, tip1, base, base1, tip1].map(raw));
        }
    }
    raws
}

/// A text batch's draw order: `0..count` cut into consecutive spans, each flagged soft when it lies in
/// one of the ascending, disjoint `soft` ranges (the soft-shadow twin draws those).
fn text_draw_spans(count: u32, soft: &[std::ops::Range<u32>]) -> Vec<(std::ops::Range<u32>, bool)> {
    let mut spans = Vec::new();
    let mut at = 0;
    for range in soft {
        if range.start > at {
            spans.push((at..range.start, false));
        }
        spans.push((range.clone(), true));
        at = range.end;
    }
    if at < count {
        spans.push((at..count, false));
    }
    spans
}

/// One batch of the overlay pass's UI draws, in the scene's pinned draw order: either a run of rects
/// sharing one texture (instanced) or a run of text (one glyph vertex buffer).
enum UiBatch {
    Rects {
        tex_bg: wgpu::BindGroup,
        instances: wgpu::Buffer,
        count: u32,
    },
    Text {
        tex_bg: wgpu::BindGroup,
        verts: wgpu::Buffer,
        count: u32,
        /// Vertex ranges (ascending, disjoint) drawn by the soft-shadow twin; the rest use the main
        /// pipeline.
        soft: Vec<std::ops::Range<u32>>,
    },
    Shapes {
        instances: wgpu::Buffer,
        count: u32,
    },
    Polygons {
        verts: wgpu::Buffer,
        count: u32,
    },
}

/// The two authored `GiVolume` gains the mesh pass applies, kept as one value because they come from
/// one component, are both **sample-time** (neither participates in the bake's cache key by value),
/// and land in the same uniform.
#[derive(Clone, Copy)]
pub(crate) struct GiStrengths {
    /// `GiVolume.sky_visibility`, or `0` when the scene declares no `GiVolume`.
    pub(crate) sky_visibility: f32,
    /// `GiVolume.bounce`, or `0` when the scene declares no `GiVolume`.
    pub(crate) bounce: f32,
}

/// Per scene mesh, whether `flag` holds; empty when it holds for every instance, so the common path
/// draws its ranges untouched.
///
/// The leading `statics` instances are summarised by `statics_fail` (some static fails `flag`), so
/// only the tail is scanned unless a flag per mesh is needed.
fn caster_flags(
    meshes: &SharedPrefix<crate::MeshInstance>,
    statics_fail: bool,
    statics: usize,
    flag: impl Fn(&crate::MeshInstance) -> bool,
) -> Vec<bool> {
    let all = !statics_fail && meshes.slice(statics..).iter().all(&flag);
    debug_assert_eq!(
        all,
        meshes.iter().all(&flag),
        "the static summary matches a full scan"
    );
    if all {
        Vec::new()
    } else {
        meshes.iter().map(flag).collect()
    }
}

/// Which per-instance flag filters a caster draw: the shadow passes read `cast_shadows`, the rain
/// occlusion map reads `rain_occluder`.
#[derive(Clone, Copy)]
enum Casters {
    Shadow,
    Rain,
}

/// Opens a depth-only `shadow` render pass over the sun atlas.
fn begin_sun_atlas_pass<'e>(
    encoder: &'e mut wgpu::CommandEncoder,
    depth: &wgpu::TextureView,
    load: wgpu::LoadOp<f32>,
    timestamp_writes: Option<wgpu::RenderPassTimestampWrites<'_>>,
) -> wgpu::RenderPass<'e> {
    encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("shadow"),
        color_attachments: &[],
        depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
            view: depth,
            depth_ops: Some(wgpu::Operations {
                load,
                store: wgpu::StoreOp::Store,
            }),
            stencil_ops: None,
        }),
        timestamp_writes,
        occlusion_query_set: None,
        multiview_mask: None,
    })
}

/// Records the frame graph's passes; constructed per frame with the uploaded resources.
struct FrameRecorder<'a> {
    r: &'a Renderer,
    /// The frame's two extents, for the two arms whose work depends on an extent the graph does not
    /// hand a recorder: [`FrameRecorder::record_resolve`] needs its *source* extent, and the scene
    /// pass needs the render extent to turn a fragment's position into an AO texture UV.
    size: FrameSize,
    camera_bg: wgpu::BindGroup,
    /// Mesh and prepass's own group 0: the same camera uniform plus the bone palette. Ground marker,
    /// sprite, particle and text keep binding [`camera_bg`](FrameRecorder::camera_bg) — they never
    /// skin a vertex.
    camera_skin_bg: wgpu::BindGroup,
    /// [`camera_skin_bg`](FrameRecorder::camera_skin_bg) over the viewmodel's view-projection; present
    /// only on a frame that draws a viewmodel.
    viewmodel_camera_skin_bg: Option<wgpu::BindGroup>,
    /// The lens camera without the skin palette, for the viewmodel-layer particles.
    viewmodel_camera_bg: Option<wgpu::BindGroup>,
    /// The viewmodel's reserved depth slice `s` (`0.0` on a frame with no viewmodel): a stored depth
    /// below it is a gun pixel. Post passes that exclude the gun compare against it.
    viewmodel_slice: f32,
    /// The uploaded bone palette (`[identity] ++ scene.bone_palette`), kept alongside the bind groups
    /// built from it so [`record_shadow`](FrameRecorder::record_shadow) can build the shadow pass's
    /// own `{shadow_view, bone_palette}` group without re-uploading it.
    bone_palette_buf: wgpu::Buffer,
    lights_bg: wgpu::BindGroup,
    /// The reflections pass's ranked probe uniform, its per-cell mask buffer and the captured cube
    /// array (`None`: the renderer's fallback is bound and the uniform's count is 0).
    probe_list_buf: wgpu::Buffer,
    probe_mask_buf: wgpu::Buffer,
    /// Set on a probe face that keeps the direct sunlight alone ([`FaceLight::Sunlight`]).
    face_sunlight: bool,
    /// The `probe_relight` pass's upload (`probe_relight.rs`); `Some` exactly when the graph
    /// declares the pass.
    probe_relight: Option<crate::probe_relight::RelightFrame>,
    /// The `exposure_meter` pass's upload (`exposure_meter.rs`); `Some` exactly when the graph
    /// declares the pass, which also picks the composite's optional `exposure_tex`.
    exposure_meter: Option<crate::exposure_meter::MeterFrame>,
    probe_cube_view: Option<wgpu::TextureView>,
    /// The probes' emissive cube array; absent when no probe sees emissive.
    probe_emissive_view: Option<wgpu::TextureView>,
    /// The probes' sunlight cube array; absent when no probe holds direct sunlight.
    probe_sunlight_view: Option<wgpu::TextureView>,
    /// The mesh group-2 sun uniform (real when the scene has a sun, zeroed otherwise). Also bound to
    /// the shadow pass's `ShadowView` layout — its first 64 bytes are `light_space`.
    sun_buf: wgpu::Buffer,
    /// The mesh group-2 local-shadow storage arrays ([`local_shadow_tables`]); never empty.
    local_views_buf: wgpu::Buffer,
    light_shadow_buf: wgpu::Buffer,
    /// This frame's sun, or `None` for a sunless scene — the *content*. Its `light_space` and
    /// `direction` drive the light-shaft march and its colour tints the shafts in the composite.
    ///
    /// Whether that sun casts is [`has_shadow_map`](FrameRecorder::has_shadow_map) beside it, and
    /// the two are deliberately separate: a machine can mask shadows off, and the frame is then a
    /// sunlit one with no map.
    sun: Option<crate::scene::SunData>,
    /// Whether the graph declared a shadow map this frame. Picks the group-2 shadow texture in
    /// `record_scene` (the graph's `shadow_map` against the 1×1 fallback), counts the scene pass's
    /// first conditional input slot, and mirrors the `shadow` pass's presence.
    has_shadow_map: bool,
    /// Whether the graph declared the lighting tail on `transparents` and `transparent_depth` (a blended
    /// mesh, a shadowed rain or a shadowed particle); [`transparent_sun_group`](FrameRecorder::transparent_sun_group)
    /// reads it only then.
    transparent_lighting: bool,
    /// Whether this frame runs the ambient-occlusion chain. Picks the group-3 AO texture in
    /// `record_scene` (the graph's `ssao_blur` when true, the 1×1 fallback when false), sets the
    /// shader's `EnvParams.ao` flag, and gates the three passes' presence.
    has_ao: bool,
    /// Whether this frame runs the light-shaft chain — the scene asked for shafts *and* has a sun.
    /// Picks the composite's optional `shafts_tex` (the graph's `shafts_blur` against the 1×1
    /// fallback), sets its uniform flag, and mirrors the two passes' presence.
    has_shafts: bool,
    /// Whether this frame runs the local-light in-scatter pair; mirrors [`PostChain::medium_scatter`].
    has_medium_scatter: bool,
    /// Whether that pass also carries the GI term; mirrors [`PostChain::medium_gi`].
    has_medium_gi: bool,
    /// Whether the scene pass writes `scene_medium`; mirrors [`PostChain::mesh_medium_scheduled`].
    has_mesh_medium: bool,
    /// Whether the scene pass draws its meshes through the `COATED` twins; mirrors [`PostChain::mesh_coat`].
    has_mesh_coat: bool,
    /// The selected scattering lights, ascending light-list order; empty unless `has_medium_scatter`.
    scatter_lights: Vec<shader_gen::ScatterLight>,
    /// The shadow views those lanes index, compacted (`medium_pass::scatter_views`).
    scatter_views: Vec<shader_gen::LocalView>,
    /// Whether this frame runs the depth-of-field chain. Picks the composite's optional `dof_tex` (the
    /// graph's `dof` target against the 1×1 fallback), sets its uniform flag, and mirrors the two
    /// passes' presence.
    has_dof: bool,
    /// Whether this frame runs the anamorphic streak chain. Picks the composite's optional `lens_tex`
    /// (the chain's `lens_up_0` against the 1×1 fallback), sets its uniform flag, and mirrors the ten
    /// passes' presence.
    has_anamorphic: bool,
    /// The scene's uploaded `.cube` LUT, or `None` for the 1×1×1 fallback. Set by
    /// [`Renderer::lut_view`]; the composite's uniform flag mirrors it.
    lut_view: Option<wgpu::TextureView>,
    /// The LUT's uniform parameters, present exactly when `lut_view` is.
    lut_params: Option<LutParams>,
    /// Whether this frame draws the transparent layer ([`PostChain::transparent_depth_scheduled`]).
    /// Picks the composite's optional `transparent_depth_tex` (the layer target against the 1×1
    /// fallback), sets its uniform flag, and mirrors the pass's presence.
    has_transparent_depth: bool,
    /// Whether that layer carries the weighted medium in blue ([`PostChain::transparent_medium_scheduled`]);
    /// sets the composite's `medium_gi.z`.
    has_transparent_medium: bool,
    /// Whether this frame runs the SMAA passes. The composite then runs with its grain and dither
    /// zeroed, because `smaa_blend` applies them after the blend (unless a resample follows).
    has_smaa: bool,
    /// Whether this frame runs the painterly passes; their last one then takes the grain and dither
    /// from `composite` ([`later_pass_owns_film`]).
    has_paint: bool,
    /// Whether they run below the render extent ([`PostChain::paint_reduced`]), which moves the fade,
    /// the grain and the dither from `paint_filter` to `paint_blend`.
    paint_reduced: bool,
    /// Whether the resample is the last output pass ([`PostChain::resample_owns_output`]). `composite`
    /// and `smaa_blend` then run with grain and dither zeroed, and `resolve`/`upscale` apply them at
    /// the output extent.
    resample_owns_output: bool,
    /// The full-screen SSR debug view this frame draws in place of `composite`, with the colour
    /// pyramid's level count (the footprint view's scale). The trace also reads it to switch to
    /// footprint output.
    ssr_view: Option<(crate::DebugView, u32)>,
    /// The mesh pass's group-3 IBL inputs (real prefiltered cubes + flag on when the scene has an
    /// `Environment`, the 1×1 fallback cubes + flag off otherwise). Kept as the resolved views rather
    /// than a finished bind group because the group also carries the AO texture, which only the
    /// executor can resolve; `record_scene` binds the two together.
    resolved_env: ResolvedEnv,
    /// The frame's baked sky-visibility probe volume and its placement (the 1×1×1 fallback and a
    /// zero flag on a frame with no `GiVolume`). Kept as the resolved view rather than a finished
    /// bind group for the same reason [`FrameRecorder::resolved_env`] is: it shares group 3 with the
    /// AO texture, which only the executor can resolve.
    resolved_gi: ResolvedGi,
    /// This frame's injection uploads, `Some` exactly when the graph scheduled the `gi_inject` pass
    /// — the partitioned dynamic light set, its world-space bin, and the bake's hit cache. `None`
    /// binds the renderer's 1×1×1 fallback in the scene pass's dynamic slot and zeroes the shader's
    /// `gi_bounce.y`, which is the same code path a scene with no marked light takes.
    gi_inject: Option<GiInjectFrame>,
    /// The authored `GiVolume.sky_visibility`, or `0` when the scene declares no `GiVolume`. Rides
    /// `EnvParams.params.w`; the shader's factor is `mix(1, visibility, this)`, so `0` is an exact
    /// 1.0 multiply. Its `bounce` sibling rides `EnvParams.gi_bounce.x` and is the shader's gate: at
    /// `0` the bounce volumes were never baked, the fallbacks are bound, and the add is not reached.
    gi_strengths: GiStrengths,
    /// The sky bind group, `Some` only when the scene carries an `Environment`. Drives the far-depth
    /// sky fill inside the scene pass; `None` keeps the exact clear-color background.
    sky_bg: Option<wgpu::BindGroup>,
    /// The march draws the sky's cloud layer; off for the gradient and the flat layer.
    sky_march: bool,
    /// The sky is drawn from the atmosphere ([`RenderScene::atmosphere_sky`]).
    atmosphere_sky: bool,
    /// The sky-view table and its lanes for the composite's haze; `None` leaves the gradient.
    haze: Option<Haze>,
    /// A flat linear colour the scene pass clears to in place of the default clear; a secondary view's.
    background: Option<[f32; 3]>,
    /// The scene's `Environment` as plain data, or `None`. The composite reads the sky gradient out of
    /// it for the medium's ambient in-scatter, which is a *fullscreen* pass and so cannot go through
    /// `sky_bg` (that group belongs to the scene pass's sky triangle).
    environment: Option<crate::scene::EnvironmentData>,
    /// The scene's imaging settings, or [`PostData::default`] when it declares no `PostProcess` —
    /// the resolved numbers the `bloom_threshold` and `composite` passes upload as uniforms. Every
    /// default reproduces the pre-`PostProcess` bytes exactly.
    post: PostData,
    /// The camera's world→clip matrix. The `ssao` pass projects each hemisphere sample back into the
    /// frame with it; every other pass reads it only through `camera_bg`.
    view_proj: Mat4,
    /// The camera's inverse view-projection, inverted once per frame here rather than per fragment:
    /// the composite reconstructs a fogged pixel's world position from its depth, and the matrix is
    /// already on the CPU (`Plan/post-process-pipeline.md`). Uploaded on every frame, fog or
    /// not, because the composite's uniform has one shape.
    inv_view_proj: Mat4,
    /// The matrices and camera position of the reflection passes.
    reflection_space: crate::ssr_trace::ReflectionSpace,
    /// The camera's world position — the other end of the ray the fog integrates along.
    camera_position: Vec3,
    /// [`RenderCamera::view_forward_lane`]: the one view direction of an orthographic camera.
    view_forward: [f32; 4],
    /// The cloud layer's lanes the shaft march reads.
    cloud_lanes: [[f32; 4]; 2],
    /// The camera projection's `[1][1]` (focal length over half the frame height), which the SSR trace
    /// turns into pixels per world unit at a hit.
    proj_y: f32,
    mesh_draws: Vec<MeshDraw>,
    mesh_asset_draws: Vec<MeshAssetDraw>,
    /// The silhouette mask's direct draws; empty unless `has_silhouette`.
    silhouette_draws: Vec<MeshDraw>,
    silhouette_asset_draws: Vec<MeshAssetDraw>,
    /// Whether this frame runs `silhouette_mask`; mirrors [`PostChain::silhouette`].
    has_silhouette: bool,
    blended_draw: Option<blended::BlendedDraw>,
    /// The composite's silhouette uniform lanes; zeroed unless `has_silhouette`.
    silhouette_lanes: silhouette::CompositeLanes,
    /// This frame's cull inputs; `None` when the graph schedules no `cull`, or when no world draw packed an instance.
    cull: Option<CullFrame>,
    /// The scene's drop shadows and their occlusion atlas layout; empty and `None` when the graph
    /// schedules neither projector pass.
    drop_shadows: Vec<DropShadowInstance>,
    occlusion_atlas: Option<OcclusionAtlas>,
    /// The scene's drawable decals, packed; empty when the graph schedules no decal work.
    decals: DecalFrame,
    /// The frame's surface ribbons, drawn by the lit decal pass.
    ribbons: surface_ribbon::RibbonDraws,
    /// The five motion passes' upload; `Some` exactly when the graph declares them.
    motion: Option<motion_blur::MotionFrame>,
    /// This frame's local-light shadow grants, or `None` when the graph schedules no `local_shadow`
    /// pass, and the world bounds of every `scene.meshes` instance the per-view cull tests (empty
    /// without a plan).
    local_shadow: Option<LocalShadowPlan>,
    /// The sun's fitted cascades, or `None` for the anchored single map.
    sun_cascades: Option<SunCascades>,
    /// Whether the scene pass draws the `sun_cascades` debug view ([`sun_cascade_view`]).
    sun_cascade_view: bool,
    /// Whether the scene pass draws the `irradiance` debug view.
    irradiance_view: bool,
    /// The fit packed for the mesh `Sun` uniform and the shafts march; count 0 without a fit.
    sun_lanes: SunCascadeLanes,
    /// The cull view of the first granted local shadow view: view 0 is the camera and the sun's maps
    /// follow it.
    local_cull_base: u32,
    /// The sun atlas's tile edge, the chain's `shadow_map`.
    sun_tile: u32,
    /// The persistent object-space box table, one row per [`crate::cull::bounds_slot`]; the cull
    /// binds it, and the table tests read it back.
    #[cfg_attr(not(test), expect(dead_code, reason = "the cull binds it at prepare"))]
    cull_bounds_buf: wgpu::Buffer,
    /// Per scene mesh, whether it writes shadow maps; empty when every instance does.
    casts: Vec<bool>,
    /// Per scene mesh, whether it writes the rain occlusion map; empty when every instance does.
    rain_casts: Vec<bool>,
    /// The scene's ground markers, or `None` when it authors none — in which case the scene pass
    /// binds no marker pipeline and issues no marker draw.
    ground_marker_draw: Option<GroundMarkerDraw>,
    /// The scene's debug lines, or `None` — drawn by the overlay pass, after the frame blit and before
    /// the UI.
    debug_line_draw: Option<DebugLineDraw>,
    sprite_draws: Vec<SpriteDraw>,
    /// The scene's particles, already sorted back-to-front, or `None` when it carries none — in
    /// which case the scene pass binds no particle pipeline and issues no particle draw.
    particle_draw: Option<ParticleDraw>,
    terrain: Option<terrain_draw::TerrainFrame>,
    /// The scene's weapon trails, already sorted back-to-front and expanded to a triangle list, or
    /// `None` when it carries none — in which case the scene pass binds no trail pipeline.
    trail_draw: Option<TrailDraw>,
    rain_draw: Option<rain::RainDraw>,
    /// The scene pass's wetness inputs, present when the graph schedules the `rain_occlusion` map
    /// (its last read of the scene pass).
    wet: Option<rain::WetFrame>,
    text_draws: Vec<TextDraw>,
    /// The UI draws split at each screen effect's `ui_start`: one batch list per segment, so
    /// `screen_effects.len() + 1` of them (a single list when the frame applies no effect).
    ui_batches: Vec<Vec<UiBatch>>,
    /// The effects this frame applies, in UI order; effect `k` draws in the `screen_fx_k` pass.
    screen_effects: Vec<ScreenEffectData>,
}

impl PassRecorder for FrameRecorder<'_> {
    fn record(&self, pass: &mut RecordedPass<'_>) {
        match pass.kind {
            pass::SHADOW => self.record_shadow(pass),
            pass::LOCAL_SHADOW => self.record_local_shadow(pass),
            pass::PREPASS => self.record_prepass(pass),
            pass::SILHOUETTE_MASK => self.record_silhouette_mask(pass),
            pass::SSAO => self.record_ssao(pass),
            pass::SHAFTS => self.record_shafts(pass),
            pass::MEDIUM_SCATTER => self.record_medium_scatter(pass),
            pass::MEDIUM_SCATTER_BLUR => self.record_medium_scatter_blur(pass),
            pass::DOF_COC => self.record_dof_coc(pass),
            pass::DOF => self.record_dof(pass),
            // Two pass names, one filter: the 4×4 box that cancels a `BAYER4` period, whichever
            // estimate dithered with it this pass names (`box_blur.wgsl`).
            pass::SSAO_BLUR | pass::SHAFTS_BLUR => self.record_box_blur(pass),
            pass::GI_INJECT => self.record_gi_inject(pass),
            pass::PROBE_RELIGHT => self.record_probe_relight(pass),
            pass::EXPOSURE_METER => self.record_exposure_meter(pass),
            pass::CULL => self.record_cull(pass),
            pass::SCENE => self.record_scene(pass),
            pass::REFLECTIONS => self.record_reflections(pass),
            pass::SSR_BLEND => self.record_ssr_blend(pass),
            pass::DROP_SHADOW_OCCLUSION => self.record_drop_shadow_occlusion(pass),
            pass::RAIN_OCCLUSION => self.record_rain_occlusion(pass),
            pass::DECAL_RECEIVERS => self.record_decal_receivers(pass),
            pass::DECALS_LIT => self.record_decals_lit(pass),
            pass::VELOCITY => self.record_velocity(pass),
            pass::VELOCITY_ROWS => self.record_velocity_rows(pass),
            pass::VELOCITY_TILES => self.record_velocity_tiles(pass),
            pass::VELOCITY_NEIGHBOURS => self.record_velocity_neighbours(pass),
            pass::MOTION_BLUR => self.record_motion_blur(pass),
            pass::PROJECTOR => self.record_projector(pass),
            pass::HIZ_SEED | pass::HIZ_REDUCE => self.record_hiz(pass),
            pass::SSR_COLOR_SEED | pass::SSR_COLOR_REDUCE => self.record_ssr_color(pass),
            pass::SSR_TRACE => self.record_ssr_trace(pass),
            pass::SSR_DEBUG => self.record_ssr_debug(pass),
            pass::PROBE_DEBUG => self.record_probe_debug(pass),
            pass::LOCAL_SHADOW_DEBUG => self.record_local_shadow_debug(pass),
            pass::IRRADIANCE_DEBUG => self.record_irradiance_debug(pass),
            pass::EXPOSURE_METER_DEBUG => self.record_exposure_meter_debug(pass),
            pass::PROBE_FACE => self.record_probe_face(pass),
            pass::TRANSPARENTS => self.record_transparents(pass),
            pass::TRANSPARENT_DEPTH => self.record_transparent_depth(pass),
            // The bright-pass threshold (`PostProcess.bloom_threshold`; default 1.0 reproduces the
            // old shader literal).
            pass::BLOOM_THRESHOLD => {
                let bloom = BloomThreshold {
                    level: self.post.bloom_threshold,
                    pad0: 0.0,
                    pad1: 0.0,
                    pad2: 0.0,
                };
                self.fullscreen_effect(pass, ShaderId::Threshold, &[], bytemuck::bytes_of(&bloom));
            }
            // The whole imaging stack in one uniform. Each knob's default reproduces an old shader
            // literal or an outright absent step, so a scene with no `PostProcess` — and equally one
            // with a fully-default `PostProcess` — takes the frozen path (see `composite.wgsl`).
            pass::COMPOSITE => {
                let composite = Composite {
                    strength: self.post.bloom_strength,
                    exposure: compensated(
                        self.post.exposure,
                        self.post.exposure_compensation,
                        self.r.brightness,
                    ),
                    tonemap: tonemap_selector(self.post.tonemap),
                    // The last output pass applies the grain and the dither: the painterly filter, the
                    // blend under SMAA or the resample under a scale; otherwise these are exactly the
                    // post settings.
                    dither: u32::from(self.post.dither && !self.later_pass_owns_film()),
                    lift: self.post.lift,
                    contrast: self.post.contrast,
                    gamma: self.post.gamma,
                    saturation: self.post.saturation,
                    gain: self.post.gain,
                    temperature: self.post.temperature,
                    tint: self.post.tint,
                    fog_start: self.post.fog_start,
                    fog_height: self.post.fog_height,
                    fog_height_falloff: self.post.fog_height_falloff,
                    fog_color: self.post.fog_color,
                    fog_density: self.post.fog_density,
                    cam_pos: self.camera_position.to_array(),
                    vignette: self.post.vignette,
                    vignette_radius: self.post.vignette_radius,
                    // Mirrors the graph exactly, so the composite runs only when both DoF passes ran
                    // and `dof_tex` is real.
                    dof: u32::from(self.has_dof),
                    chromatic_aberration: self.post.chromatic_aberration,
                    halation: self.post.halation,
                    // The shafts carry the sun's own premultiplied colour; the flag mirrors the graph
                    // exactly, so it is on only when both passes ran and `shafts_tex` is real.
                    shafts_color: self.sun.map_or([0.0; 3], |sun| sun.color.to_array()),
                    shafts: u32::from(self.has_shafts),
                    grain: if self.later_pass_owns_film() {
                        0.0
                    } else {
                        self.post.grain
                    },
                    grain_size: self.post.grain_size,
                    fog_albedo: self.post.fog_albedo,
                    // No `Environment` is no sky term, expressed by zeroing the *blend* rather than by
                    // a second flag or a second pipeline — the shadow pass's zeroed-uniform precedent.
                    // So a scene that authors `fog_sky` without an `Environment` renders exactly like
                    // one that does not author it at all.
                    fog_sky: match self.environment {
                        Some(_) => self.post.fog_sky,
                        None => 0.0,
                    },
                    sky_zenith: self.environment.map_or([0.0; 3], |env| env.sky_zenith),
                    sky_horizon: self.environment.map_or([0.0; 3], |env| env.sky_horizon),
                    sky_ground: self.environment.map_or([0.0; 3], |env| env.sky_ground),
                    transparent_depth: u32::from(self.has_transparent_depth),
                    viewmodel_slice: self.viewmodel_slice,
                    medium_scatter: u32::from(self.has_medium_scatter),
                    inv_view_proj: self.inv_view_proj.to_cols_array_2d(),
                    view_forward: self.view_forward,
                    medium_gi: [
                        u32::from(self.has_medium_gi),
                        u32::from(self.has_mesh_medium),
                        u32::from(self.has_transparent_medium),
                        u32::from(self.haze.is_some()),
                    ],
                    silhouette: self.silhouette_lanes.header,
                    silhouette_forward: self.silhouette_lanes.forward,
                    silhouette_styles: self.silhouette_lanes.styles,
                    // Both gains are normalized by Rec.709 luma here, so `anamorphic` and `halation`
                    // stay strengths on bloom's scale and the tints change only the hue.
                    anamorphic_gain: if self.has_anamorphic {
                        luma_normalized(self.post.anamorphic_tint)
                            .map(|channel| channel * self.post.anamorphic)
                    } else {
                        [0.0; 3]
                    },
                    anamorphic: u32::from(self.has_anamorphic),
                    halation_custom_gain: self
                        .post
                        .halation_color
                        .map_or([0.0; 3], luma_normalized),
                    halation_custom: u32::from(self.post.halation_color.is_some()),
                    lut_min: self.lut_params.map_or([0.0; 3], |p| p.min),
                    lut: u32::from(self.lut_view.is_some()),
                    lut_scale: self.lut_params.map_or([0.0; 3], |p| p.scale),
                    lut_strength: self.lut_params.map_or(0.0, |p| p.strength),
                    metered: u32::from(self.exposure_meter.is_some()),
                    grain_animated: u32::from(self.post.grain_tick.is_some()),
                    grain_tick: self.post.grain_tick.unwrap_or(0),
                    film_carry: u32::from(self.later_pass_owns_film()),
                    haze_sun: self
                        .haze
                        .as_ref()
                        .map_or([0.0; 4], |h| h.sun.extend(0.0).to_array()),
                    haze_dir: self
                        .haze
                        .as_ref()
                        .map_or([0.0; 4], |h| h.to_sun.extend(h.horizon).to_array()),
                };
                // The composite's three optional inputs, each at the binding the WGSL itself declares,
                // so neither can move the other and turning one off cannot shift the one behind it.
                let optional = [
                    OptionalInput {
                        binding: shader_gen::SHAFTS_TEX_BINDING,
                        present: self.has_shafts,
                        fallback: &self.r.fallback_hdr.view,
                    },
                    OptionalInput {
                        binding: shader_gen::DOF_TEX_BINDING,
                        present: self.has_dof,
                        fallback: &self.r.fallback_hdr.view,
                    },
                    OptionalInput {
                        binding: shader_gen::TRANSPARENT_DEPTH_TEX_BINDING,
                        present: self.has_transparent_depth,
                        fallback: &self.r.fallback_hdr.view,
                    },
                    OptionalInput {
                        binding: shader_gen::MEDIUM_SCATTER_TEX_BINDING,
                        present: self.has_medium_scatter,
                        fallback: &self.r.fallback_hdr.view,
                    },
                    OptionalInput {
                        binding: shader_gen::SCENE_MEDIUM_TEX_BINDING,
                        present: self.has_mesh_medium,
                        fallback: &self.r.fallback_hdr.view,
                    },
                    OptionalInput {
                        binding: shader_gen::SILHOUETTE_MASK_TEX_BINDING,
                        present: self.has_silhouette,
                        fallback: &self.r.fallback_hdr.view,
                    },
                    OptionalInput {
                        binding: shader_gen::SILHOUETTE_DEPTH_TEX_BINDING,
                        present: self.has_silhouette,
                        fallback: &self.r.fallback_shadow.view,
                    },
                    OptionalInput {
                        binding: shader_gen::LENS_TEX_BINDING,
                        present: self.has_anamorphic,
                        fallback: &self.r.fallback_hdr.view,
                    },
                    OptionalInput::fixed(
                        shader_gen::LUT_TEX_BINDING,
                        self.lut_view.as_ref().unwrap_or(&self.r.fallback_lut.view),
                    ),
                    OptionalInput {
                        binding: shader_gen::EXPOSURE_TEX_BINDING,
                        present: self.exposure_meter.is_some(),
                        fallback: self.r.exposure_meter.fallback(),
                    },
                    OptionalInput::fixed(
                        shader_gen::SKY_VIEW_TEX_BINDING,
                        self.haze
                            .as_ref()
                            .map_or(&self.r.fallback_hdr.view, |h| &h.view),
                    ),
                ];
                self.fullscreen_effect(
                    pass,
                    ShaderId::Composite,
                    &optional,
                    bytemuck::bytes_of(&composite),
                );
            }
            pass::CLOUD_MARCH => self.record_cloud_march(pass),
            pass::PAINT_DOWN => self.record_paint_down(pass),
            pass::PAINT_TENSOR => self.record_paint_tensor(pass),
            pass::PAINT_FILTER => self.record_paint_filter(pass),
            pass::PAINT_BLEND => self.record_paint_blend(pass),
            pass::SMAA_EDGES => self.record_smaa_edges(pass),
            pass::SMAA_WEIGHTS => self.record_smaa_weights(pass),
            pass::SMAA_BLEND => self.record_smaa_blend(pass),
            pass::RESOLVE => self.record_resolve(pass),
            pass::UPSCALE => self.record_upscale(pass),
            pass::OVERLAY => self.record_overlay(pass),
            name if pass::SCREEN_FX.contains(&name) => {
                let k = pass::SCREEN_FX.iter().position(|n| *n == name).unwrap_or(0);
                self.record_screen_fx(pass, k);
            }
            // The pyramid's ten passes (and the streak chain's) are label arrays, not single constants, so they dispatch by
            // position rather than by pattern. Only the *first* downsample Karis-averages.
            other => {
                if let Some(level) = pass::BLOOM_DOWN.iter().position(|&name| name == other) {
                    self.record_bloom_down(pass, level == 0);
                } else if pass::BLOOM_UP.contains(&other) {
                    self.record_bloom_up(pass);
                } else if let Some(level) = pass::LENS_DOWN.iter().position(|&name| name == other) {
                    self.record_lens_down(pass, level == 0);
                } else if pass::LENS_UP.contains(&other) {
                    self.record_lens_up(pass);
                } else {
                    panic!("unknown frame-graph pass `{other}`");
                }
            }
        }
    }
}

impl FrameRecorder<'_> {
    /// Group 0 for a mesh batch: the viewmodel's camera for a viewmodel batch, the world's otherwise
    /// (and for a viewmodel batch on a frame that has no viewmodel camera).
    fn camera_group_for(&self, viewmodel: bool) -> &wgpu::BindGroup {
        match (&self.viewmodel_camera_skin_bg, viewmodel) {
            (Some(bg), true) => bg,
            _ => &self.camera_skin_bg,
        }
    }

    /// The scene-pass mesh pipeline for a draw in `variant`, `medium` when the pass writes
    /// `scene_medium`: the `VIEWMODEL` twin exactly when the draw binds the lens camera
    /// ([`Self::camera_group_for`]), the `SUN_CASCADE_VIEW` twin on a frame showing that view and the
    /// `COATED` one on a frame with a clear coat.
    fn scene_mesh_pipeline(
        &self,
        variant: MeshVariant,
        viewmodel: bool,
        medium: bool,
    ) -> &wgpu::RenderPipeline {
        let viewmodel = viewmodel && self.viewmodel_camera_skin_bg.is_some();
        if self.irradiance_view {
            self.r.irradiance_view_pipeline(variant, viewmodel, medium)
        } else if self.sun_cascade_view {
            self.r.cascade_view_pipeline(variant, viewmodel, medium)
        } else if self.has_mesh_coat {
            self.r.coated_pipeline(variant, viewmodel, medium)
        } else if viewmodel {
            self.r.viewmodel_pipeline(variant, medium)
        } else if medium {
            self.r.medium_pipeline(ShaderId::Mesh, variant)
        } else {
            self.mesh_pipeline(ShaderId::Mesh, variant)
        }
    }

    /// The depth-only sun shadow pass (present only on a sun frame), plus the cutout caster for mask
    /// meshes: every mesh — both the per-shape primitive draws and the indexed asset draws — rendered
    /// into the graph-owned shadow map with the shadow pipeline, reusing the scene pass's instance
    /// buffers. Clears depth to 1.0 and **stores** it for the scene pass to sample.
    fn record_shadow(&self, pass: &mut RecordedPass<'_>) {
        if let Some(cascades) = &self.sun_cascades {
            return self.record_sun_cascades(pass, cascades);
        }
        let culled = culled_buffers(pass.buffer_reads, self.cull.as_ref());
        let depth_view = pass
            .depth
            .expect("the shadow pass declares a depth attachment");
        // The shadow caster's light-space uniform is the same buffer the mesh pass binds as `sun`
        // (its first 64 bytes are `light_space`, which is all `ShadowView` reads), paired with the
        // same bone palette the scene pass skins with — a skinned mesh casts its deformed shadow.
        let shadow_view_bg = skin_bind_group(
            pass.device,
            self.r.layouts.get(LayoutId::ShadowView),
            SHADOW_VIEW_BINDING,
            &self.sun_buf,
            &self.bone_palette_buf,
        );

        let mut rp = pass.encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("shadow"),
            color_attachments: &[],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: depth_view,
                depth_ops: Some(wgpu::Operations {
                    load: wgpu::LoadOp::Clear(1.0),
                    store: wgpu::StoreOp::Store,
                }),
                stencil_ops: None,
            }),
            timestamp_writes: pass.timestamp_writes(),
            occlusion_query_set: None,
            multiview_mask: None,
        });

        let mut bound = CasterPipeline::default();
        rp.set_pipeline(self.caster_pipeline(bound));
        rp.set_bind_group(SHADOW_VIEW_GROUP, &shadow_view_bg, &[]);
        self.draw_casters(
            &mut rp,
            all_ranges,
            culled.map(|c| (c, SUN_CULL_VIEW)),
            &mut bound,
            Casters::Shadow,
        );
        self.draw_terrain_casters(&mut rp, 0);
    }

    /// The ground's patches for sun map `map`, with that map's view group bound. It leaves the
    /// terrain pipeline bound.
    fn draw_terrain_casters(&self, rp: &mut wgpu::RenderPass<'_>, map: usize) {
        if let Some(terrain) = &self.terrain {
            let pipeline = self.r.pipeline(ShaderId::TerrainShadow);
            terrain.draw_casters(rp, pipeline, terrain.shadow(map));
        }
    }

    /// The shadow caster pipeline for `key`: depth-only, or the cutout caster for a mask mesh, in the
    /// draw's winding and cull variant.
    fn caster_pipeline(&self, key: CasterPipeline) -> &wgpu::RenderPipeline {
        self.mesh_pipeline(caster_shader(key), key.variant)
    }

    /// The pipeline a mesh-geometry draw records with: the shader's winding and cull variant for
    /// the draw's instances ([`MeshVariant`]).
    fn mesh_pipeline(&self, id: ShaderId, variant: MeshVariant) -> &wgpu::RenderPipeline {
        self.r.variant_pipeline(id, variant)
    }

    /// The depth+normal prepass (present only on an AO frame): the same opaque geometry the scene pass
    /// draws, into the graph's `prepass_normal` colour target and its own `prepass_depth` attachment,
    /// reusing the scene pass's instance buffers.
    ///
    /// Sprites, billboards, text and the sky are deliberately absent — they are alpha-blended or
    /// background, so they have no single depth or normal to record, and the shadow pass lives under
    /// the same restriction.
    fn record_prepass(&self, pass: &mut RecordedPass<'_>) {
        // The graph schedules the cull ahead of this pass exactly when it declares the read.
        let culled = culled_buffers(pass.buffer_reads, self.cull.as_ref());
        let depth_view = pass.depth.expect("the prepass declares a depth attachment");
        let target = pass.colors()[0].view;

        let mut rp = pass.encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("prepass"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: target,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    // A zero normal is what an unwritten texel reads as, which `ssao` never reaches:
                    // it skips any pixel still at far depth.
                    load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: depth_view,
                depth_ops: Some(wgpu::Operations {
                    load: wgpu::LoadOp::Clear(1.0),
                    store: wgpu::StoreOp::Store,
                }),
                stencil_ops: None,
            }),
            timestamp_writes: pass.timestamp_writes(),
            occlusion_query_set: None,
            multiview_mask: None,
        });

        rp.set_pipeline(self.r.pipeline(ShaderId::Prepass));
        rp.set_bind_group(CAMERA_GROUP, &self.camera_skin_bg, &[]);
        let mut variant = MeshVariant::PLAIN;
        // The gun stays out of the prepass, its only reader being SSAO: the AO texture is then the
        // no-gun frame's, so it cannot halo.
        for draw in self.mesh_draws.iter().filter(|d| !d.viewmodel) {
            rp.set_bind_group(MATERIAL_GROUP, &self.r.default_material_bg, &[]);
            if draw.variant() != variant {
                variant = draw.variant();
                rp.set_pipeline(self.mesh_pipeline(ShaderId::Prepass, variant));
            }
            let mb = self.r.mesh_of(draw.shape);
            rp.set_vertex_buffer(0, mb.buffer.slice(..));
            let DrawSource {
                instances,
                bytes,
                indirect,
            } = draw.source(culled, 0);
            rp.set_vertex_buffer(1, instances.slice(bytes));
            match indirect {
                Some((args, at)) => rp.draw_indirect(args, at),
                None => rp.draw(0..mb.vertex_count, 0..draw.count),
            }
        }
        for draw in self.mesh_asset_draws.iter().filter(|d| !d.viewmodel) {
            if draw.variant() != variant {
                variant = draw.variant();
                rp.set_pipeline(self.mesh_pipeline(ShaderId::Prepass, variant));
            }
            for level in 0..draw.level_count(culled, 0) {
                let mesh = draw.level(level);
                if mesh.index_count == 0 {
                    continue;
                }
                rp.set_bind_group(MATERIAL_GROUP, &mesh.material_bg, &[]);
                rp.set_vertex_buffer(0, mesh.vertices.slice(..));
                let DrawSource {
                    instances,
                    bytes,
                    indirect,
                } = draw.source(culled, 0, level);
                rp.set_vertex_buffer(1, instances.slice(bytes));
                rp.set_index_buffer(mesh.indices.slice(..), wgpu::IndexFormat::Uint32);
                match indirect {
                    Some((args, at)) => rp.draw_indexed_indirect(args, at),
                    None => rp.draw_indexed(0..mesh.index_count, 0, 0..draw.count),
                }
            }
        }
        if let Some(terrain) = &self.terrain {
            rp.set_bind_group(CAMERA_GROUP, &self.camera_skin_bg, &[]);
            let pipeline = self
                .r
                .camera_terrain_pipeline(terrain, CameraTerrain::Prepass);
            terrain.draw(&mut rp, pipeline, terrain.main.clone());
        }
    }

    /// The occluded-silhouette mask: the silhouetted meshes only, into the graph's `silhouette_mask`
    /// colour target and its own depth attachment. The prepass's recording with no cull, no viewmodel
    /// and level 0 only: the mask draws every instance directly.
    fn record_silhouette_mask(&self, pass: &mut RecordedPass<'_>) {
        let depth_view = pass
            .depth
            .expect("the silhouette mask declares a depth attachment");
        let target = pass.colors()[0].view;
        let mut rp = pass.encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("silhouette_mask"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: target,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: depth_view,
                depth_ops: Some(wgpu::Operations {
                    load: wgpu::LoadOp::Clear(1.0),
                    store: wgpu::StoreOp::Store,
                }),
                stencil_ops: None,
            }),
            timestamp_writes: pass.timestamp_writes(),
            occlusion_query_set: None,
            multiview_mask: None,
        });

        rp.set_pipeline(self.r.pipeline(ShaderId::SilhouetteMask));
        rp.set_bind_group(CAMERA_GROUP, &self.camera_skin_bg, &[]);
        let mut variant = MeshVariant::PLAIN;
        for draw in &self.silhouette_draws {
            rp.set_bind_group(MATERIAL_GROUP, &self.r.default_material_bg, &[]);
            if draw.variant() != variant {
                variant = draw.variant();
                rp.set_pipeline(self.mesh_pipeline(ShaderId::SilhouetteMask, variant));
            }
            let mb = self.r.mesh_of(draw.shape);
            rp.set_vertex_buffer(0, mb.buffer.slice(..));
            let DrawSource {
                instances, bytes, ..
            } = draw.source(None, 0);
            rp.set_vertex_buffer(1, instances.slice(bytes));
            rp.draw(0..mb.vertex_count, 0..draw.count);
        }
        for draw in &self.silhouette_asset_draws {
            if draw.variant() != variant {
                variant = draw.variant();
                rp.set_pipeline(self.mesh_pipeline(ShaderId::SilhouetteMask, variant));
            }
            let mesh = draw.level(0);
            if mesh.index_count == 0 {
                continue;
            }
            rp.set_bind_group(MATERIAL_GROUP, &mesh.material_bg, &[]);
            rp.set_vertex_buffer(0, mesh.vertices.slice(..));
            let DrawSource {
                instances, bytes, ..
            } = draw.source(None, 0, 0);
            rp.set_vertex_buffer(1, instances.slice(bytes));
            rp.set_index_buffer(mesh.indices.slice(..), wgpu::IndexFormat::Uint32);
            rp.draw_indexed(0..mesh.index_count, 0, 0..draw.count);
        }
    }

    /// The screen-space ambient occlusion estimate, at a fraction of the output extent, from the
    /// prepass's `[depth, normal]` (the pass's declared read order, which is also the shader's binding
    /// order). The authored intensity is folded in here so the blurred result *is* the factor the mesh
    /// pass multiplies by.
    fn record_ssao(&self, pass: &mut RecordedPass<'_>) {
        let ssao = shader_gen::Ssao {
            view_proj: self.view_proj.to_cols_array_2d(),
            inv_view_proj: self.inv_view_proj.to_cols_array_2d(),
            cam_pos: self.camera_position.to_array(),
            radius: self.post.ssao_radius,
            bias: self.post.ssao_bias,
            intensity: self.post.ssao,
            samples: self.r.quality_params.ssao_samples,
            pad0: 0.0,
        };
        self.fullscreen_effect(pass, ShaderId::Ssao, &[], bytemuck::bytes_of(&ssao));
    }

    /// The depth-of-field prefilter, at a fraction of the output extent, from the scene pass's
    /// `[colour, depth]` (the pass's declared read order, which is also the shader's binding order).
    /// It writes the area-averaged colour with each texel's signed circle of confusion in its alpha,
    /// so the gather behind it does one filterable fetch per tap.
    fn record_dof_coc(&self, pass: &mut RecordedPass<'_>) {
        let params = shader_gen::DofCoc {
            inv_view_proj: self.inv_view_proj.to_cols_array_2d(),
            cam_pos: self.camera_position.to_array(),
            focus_distance: self.post.focus_distance,
            max_coc: self.post.dof,
            transparent_depth: u32::from(self.has_transparent_depth),
            viewmodel_slice: self.viewmodel_slice,
            pad2: 0.0,
            view_forward: self.view_forward,
        };
        let optional = [OptionalInput {
            binding: shader_gen::COC_LAYER_BINDING,
            present: self.has_transparent_depth,
            fallback: &self.r.fallback_hdr.view,
        }];
        self.fullscreen_effect(
            pass,
            ShaderId::DofCoc,
            &optional,
            bytemuck::bytes_of(&params),
        );
    }

    /// The depth-of-field gather: one disc over the prefilter's target. The target's own texel height
    /// comes from the pass, because the disc's radius is authored as a fraction of the frame's height
    /// and the gather walks it in texels.
    fn record_dof(&self, pass: &mut RecordedPass<'_>) {
        let height = pass.colors()[0].extent.height.max(1) as f32;
        let params = shader_gen::Dof {
            max_coc: self.post.dof,
            texel: 1.0 / height,
            taps: self.r.quality_params.dof_taps,
            pad0: 0.0,
        };
        self.fullscreen_effect(pass, ShaderId::Dof, &[], bytemuck::bytes_of(&params));
    }

    /// The 4×4 box blur, over whichever Bayer-dithered estimate this pass names — the AO factor or the
    /// shaft term. Source and target share an extent, so one target texel is one source texel.
    fn record_box_blur(&self, pass: &mut RecordedPass<'_>) {
        let [u, v] = target_texel(pass);
        let params = shader_gen::BoxBlurParams {
            texel: [u, v, 0.0, 0.0],
        };
        self.fullscreen_effect(pass, ShaderId::BoxBlur, &[], bytemuck::bytes_of(&params));
    }

    /// The frustum cull: one compute pass compacting the world instances the camera sees into the
    /// graph buffers `prepass` and `scene` draw from.
    fn record_cull(&self, pass: &mut RecordedPass<'_>) {
        let [scratch, instances, args] = pass.buffer_writes else {
            unreachable!("the cull pass declares three buffers");
        };
        {
            let mut compute = pass.begin_compute();
            let Some(cull) = self.cull.as_ref() else {
                return;
            };
            cull.encode(
                &self.r.cull_pipelines,
                &mut compute,
                CullTargets {
                    scratch,
                    instances,
                    args,
                },
            );
        }
        if let (Some(ring), Some(cull)) = (
            self.r.cull_stats.borrow_mut().as_mut(),
            self.cull.as_ref().filter(|cull| !cull.names().is_empty()),
        ) {
            ring.file(
                pass.device,
                pass.encoder,
                args,
                SampleMeta {
                    names: cull.names().to_vec(),
                    tested: cull.tested().to_vec(),
                    skinned: cull.skinned().to_vec(),
                    buckets: cull.buckets(),
                    bucket_cap: cull.shape().buckets,
                    levels: cull.shape().levels,
                },
                cull.is_empty(),
            );
        }
    }

    /// The dynamic-light injection: the frame graph's one compute pass, writing this frame's
    /// dynamic bounce into the graph-owned probe volume (`gi_inject.rs`).
    ///
    /// The bind group is built before the compute pass is opened, because opening it borrows the
    /// encoder mutably — the same ordering [`FrameRecorder::record_scene`] uses. The graph declares
    /// this pass exactly when [`FrameRecorder::gi_inject`] is `Some`, so the `expect` is the
    /// scheduling predicate's own claim rather than a runtime possibility.
    fn record_gi_inject(&self, pass: &mut RecordedPass<'_>) {
        let frame = self
            .gi_inject
            .as_ref()
            .expect("the graph schedules gi_inject exactly when this frame uploaded for it");
        let out = pass
            .storage
            .expect("the gi_inject pass declares a storage texture");
        let bind = self.r.gi_inject.bind_group(pass.device, frame, out);
        // `begin_compute` carries the graph's timestamp pair, so the pass reports its GPU time under
        // its own name in `--dump-timings` and the profiler with no special-casing downstream.
        let mut compute = pass.begin_compute();
        self.r.gi_inject.dispatch(&mut compute, frame, &bind);
    }

    /// The probe relight: a compute pass writing the per-probe irradiance table `reflections` reads.
    /// Bound and recorded like [`record_gi_inject`](FrameRecorder::record_gi_inject); the graph
    /// declares the pass exactly when [`FrameRecorder::probe_relight`] is `Some`.
    fn record_probe_relight(&self, pass: &mut RecordedPass<'_>) {
        let frame = self
            .probe_relight
            .as_ref()
            .expect("the graph schedules probe_relight exactly when this frame uploaded for it");
        let out = pass
            .storage
            .expect("the probe_relight pass declares a storage texture");
        let bind = self.r.probe_relight.bind_group(
            pass.device,
            frame,
            &self.resolved_env,
            &self.resolved_gi,
            out,
        );
        let mut compute = pass.begin_compute();
        self.r.probe_relight.dispatch(&mut compute, frame, &bind);
    }

    /// The exposure meter: one workgroup reading the HDR `scene` and `scene_depth` into the table
    /// `composite` reads. The graph declares the pass exactly when [`FrameRecorder::exposure_meter`]
    /// is `Some`.
    fn record_exposure_meter(&self, pass: &mut RecordedPass<'_>) {
        let frame = self
            .exposure_meter
            .as_ref()
            .expect("the graph schedules exposure_meter exactly when this frame uploaded for it");
        let out = pass
            .storage
            .expect("the exposure_meter pass declares a storage texture");
        let bind = self.r.exposure_meter.bind_group(
            pass.device,
            frame,
            pass.inputs[0],
            pass.inputs[1],
            out,
        );
        {
            let mut compute = pass.begin_compute();
            self.r.exposure_meter.dispatch(&mut compute, &bind);
        }
        if let Some(ring) = self.r.meter_readback.borrow_mut().as_mut() {
            ring.file(pass.device, pass.encoder, out.texture(), frame.range);
        }
    }

    /// The `exposure_meter` debug view: the metered frame dimmed and the table's histogram, in place
    /// of `composite`. The uniform carries the composite's CPU-side exposure and the meter's
    /// authored limits, so the view draws what the frame was metered with.
    fn record_exposure_meter_debug(&self, pass: &mut RecordedPass<'_>) {
        let frame = self
            .exposure_meter
            .as_ref()
            .expect("the view is scheduled only with a metered frame");
        let uniform = shader_gen::ExposureMeterDebug {
            exposure: compensated(
                self.post.exposure,
                self.post.exposure_compensation,
                self.r.brightness,
            ),
            log2_min: crate::exposure_meter::LOG2_MIN,
            log2_max: crate::exposure_meter::LOG2_MAX,
            target_log2: 0.18_f32.log2(),
            range: frame.range,
            clip: frame.clip,
        };
        self.fullscreen_effect(
            pass,
            ShaderId::ExposureMeterDebug,
            &[],
            bytemuck::bytes_of(&uniform),
        );
    }

    /// The sun group a transparent draw (the rain, the particles) binds: the lighting tail the graph declared
    /// ahead of `inputs`' other reads, counted as `record_blended` counts it, or the fallbacks when the frame
    /// declared none.
    pub(super) fn transparent_sun_group(
        &self,
        device: &wgpu::Device,
        inputs: &[&wgpu::TextureView],
    ) -> wgpu::BindGroup {
        let tail = if self.transparent_lighting {
            usize::from(self.has_shadow_map)
                + usize::from(self.gi_inject.is_some())
                + usize::from(self.local_shadow.is_some())
        } else {
            0
        };
        self.sun_group(device, &inputs[..tail])
    }

    /// The sun group: the sun uniform, the shadow map and the local-light atlas, read from `tail`, the
    /// lighting reads a pass declares (shadow map?, then whatever else, the local atlas last). With no
    /// lighting reads it binds the fallbacks, which `build_sun` makes unreachable.
    fn sun_group(&self, device: &wgpu::Device, tail: &[&wgpu::TextureView]) -> wgpu::BindGroup {
        let shadow_view = if self.has_shadow_map && !tail.is_empty() {
            tail[0]
        } else {
            &self.r.fallback_shadow.view
        };
        let local_atlas = if self.local_shadow.is_some() && !tail.is_empty() {
            tail[tail.len() - 1]
        } else {
            &self.r.fallback_shadow.view
        };
        self.r.sun_bind_group(
            device,
            &self.sun_buf,
            shadow_view,
            (local_atlas, &self.local_views_buf, &self.light_shadow_buf),
        )
    }

    /// The mesh lighting's bind groups 2 and 3 — the sun with its shadows, and the environment with the
    /// AO factor and the GI volumes — built from `inputs`, the conditional tail of the scene pass's
    /// reads (shadow map?, AO?, dynamic GI?, local-light atlas?, in that order). The lit decal pass
    /// shades with the same lighting, so it reads the same tail.
    fn shading_groups(
        &self,
        device: &wgpu::Device,
        inputs: &[&wgpu::TextureView],
        ao: bool,
        wet: WetInput<'_>,
        blend_live: Option<&wgpu::TextureView>,
    ) -> (wgpu::BindGroup, wgpu::BindGroup) {
        // The mesh group-2 sun bind group: the sun uniform + the shadow map + the comparison sampler.
        // On a frame that drew one the scene pass reads the graph's `shadow_map`;
        // otherwise it reads nothing, so the persistent 1×1 fallback depth texture keeps the static
        // mesh pipeline layout satisfied (`Plan/shadow-mapping.md` constraint 6). The fallback is
        // never *sampled* — `build_sun` zeroes `light_space` on exactly these frames, so the shader
        // takes its fully-lit early-out.
        //
        // The inputs are conditional and the graph declares them in this order, so the slots are
        // counted rather than fixed: shadow first when the frame has a map, then the blurred AO factor
        // when the scene enables occlusion, then the injected GI volume, and last the local-light
        // shadow atlas. A frame with no granted light (and every probe capture) binds the fallback.
        let sun_bg = self.sun_group(device, inputs);

        // Mesh group 3: the environment plus the AO factor it modulates. `ao` carries the flag, the
        // reciprocal of the render extent — what turns a fragment's framebuffer position into the AO
        // texture's UV, since the AO chain runs at a fraction of the *output* extent — and the
        // fraction of the factor that also reaches direct light.
        let (ao_view, ao_params) = if ao {
            let (render_w, render_h) = self.size.render;
            (
                inputs[usize::from(self.has_shadow_map)],
                [
                    1.0,
                    1.0 / render_w.max(1) as f32,
                    1.0 / render_h.max(1) as f32,
                    self.post.ssao_direct,
                ],
            )
        } else {
            (&self.r.fallback_hdr.view, [0.0; 4])
        };

        // The injected dynamic-bounce volume, the third and last conditional slot — counted after
        // the two above under the same rule, because the graph declares the three in this order.
        let gi_dyn = self
            .gi_inject
            .is_some()
            .then(|| inputs[usize::from(self.has_shadow_map) + usize::from(ao)]);
        // Group 3's reflection slots: the frame's real resources for a blended draw (`blend_live` is its
        // relight table or the fallback), the renderer's fallbacks for every other draw.
        let fallback_cubes = &self.r.fallback_probe_cubes;
        let reflections = match blend_live {
            Some(live) => blended::BlendReflections {
                sky: &self.resolved_env.specular,
                probe_cubes: self.probe_cube_view.as_ref().unwrap_or(fallback_cubes),
                probe_emissive: self.probe_emissive_view.as_ref().unwrap_or(fallback_cubes),
                probe_sunlight: self.probe_sunlight_view.as_ref().unwrap_or(fallback_cubes),
                probe_live: live,
                probe_list: &self.probe_list_buf,
                probe_mask: &self.probe_mask_buf,
            },
            None => blended::BlendReflections {
                sky: &self.resolved_env.specular,
                probe_cubes: fallback_cubes,
                probe_emissive: fallback_cubes,
                probe_sunlight: fallback_cubes,
                probe_live: self.r.probe_relight.fallback(),
                probe_list: &self.r.fallback_probe_list,
                probe_mask: &self.r.fallback_probe_mask,
            },
        };
        let env_bg = self.r.env_bind_group(
            device,
            &self.resolved_env,
            ao_params,
            ao_view,
            &self.resolved_gi,
            gi_dyn,
            self.gi_strengths,
            wet,
            reflections,
        );
        (sun_bg, env_bg)
    }

    /// The opaque scene pass: meshes (depth-written) into `scene`, `scene_normal` and `scene_specular`.
    fn record_scene(&self, pass: &mut RecordedPass<'_>) {
        // The depth attachment is a graph resource (`scene_depth`), resolved and handed over by the
        // executor. The recorder still owns its clear/store policy — clear to 1.0 and **store**,
        // because `composite` reads this buffer on every frame — exactly as it owns the color
        // target's clear color.
        // The graph schedules the cull ahead of this pass exactly when it declares the read.
        let culled = culled_buffers(pass.buffer_reads, self.cull.as_ref());
        let depth_view = pass
            .depth
            .expect("the scene pass declares a depth attachment");
        let [target, normal, specular] = [0, 1, 2].map(|i| pass.colors()[i].view);
        // A fourth target is either the probe capture's emissive part (HDR, the part the relight leaves
        // unscaled, drawn through `fs_capture`) or the medium mask (`R8Unorm`, through `fs_medium`).
        let fourth = pass.colors().get(3);
        let medium_mask = fourth
            .filter(|c| c.format == ludion_render_graph::TextureFormat::R8Unorm)
            .map(|c| c.view);
        let emissive = fourth
            .filter(|c| c.format != ludion_render_graph::TextureFormat::R8Unorm)
            .map(|c| c.view);

        let mut rp = pass.encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("scene"),
            color_attachments: &[
                Some(wgpu::RenderPassColorAttachment {
                    view: target,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        // A dark ambient clear so an empty scene is deep blue-grey, not pure black.
                        load: wgpu::LoadOp::Clear(self.background.map_or(
                            wgpu::Color {
                                r: 0.02,
                                g: 0.02,
                                b: 0.035,
                                a: 1.0,
                            },
                            |[r, g, b]| wgpu::Color {
                                r: f64::from(r),
                                g: f64::from(g),
                                b: f64::from(b),
                                a: 1.0,
                            },
                        )),
                        store: wgpu::StoreOp::Store,
                    },
                }),
                // A zero normal reads as "no opaque surface here".
                Some(clear_transparent(normal)),
                Some(clear_transparent(specular)),
            ]
            .into_iter()
            .chain(emissive.map(|view| Some(clear_transparent(view))))
            .chain(medium_mask.map(|view| {
                // White: a pixel no mesh drew keeps the whole medium.
                Some(wgpu::RenderPassColorAttachment {
                    view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::WHITE),
                        store: wgpu::StoreOp::Store,
                    },
                })
            }))
            .collect::<Vec<_>>(),
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: depth_view,
                depth_ops: Some(wgpu::Operations {
                    load: wgpu::LoadOp::Clear(1.0),
                    store: wgpu::StoreOp::Store,
                }),
                stencil_ops: None,
            }),
            // Custom descriptor (own depth buffer) → attach the graph's timestamp pair by hand;
            // the other passes get theirs via `begin`/`begin_clear`. None outside a timing run.
            timestamp_writes: pass.timestamp_writes(),
            occlusion_query_set: None,
            multiview_mask: None,
        });

        // A rain frame's scene pass reads the occlusion map last, after the shading tail.
        let (tail, wet) = match &self.wet {
            Some(wet) => {
                let (map, tail) = pass.inputs.split_last().expect(
                    "a rain frame schedules the occlusion map as the scene pass's last read",
                );
                (tail, Some((*map, wet)))
            }
            None => (pass.inputs, None),
        };
        let wet = WetInput::Mesh(wet);
        // A coated frame computes one indirect lobe here, so it binds the real reflection resources; with
        // probes the relight table is the last read before the rain map.
        let (tail, blend_live) = if self.has_mesh_coat && emissive.is_none() {
            match self.probe_relight {
                Some(_) => {
                    let (live, tail) = tail.split_last().expect(
                        "a coated frame with probes reads the relight table after the shading tail",
                    );
                    (tail, Some(*live))
                }
                None => (tail, Some(self.r.probe_relight.fallback())),
            }
        } else {
            (tail, None)
        };
        let (sun_bg, env_bg) = self.shading_groups(pass.device, tail, self.has_ao, wet, blend_live);

        // Meshes.
        // A probe capture draws no viewmodel (`face_scene` drops the gun).
        let mesh_pipeline = |variant, viewmodel| {
            if emissive.is_some() {
                self.r.capture_pipeline(ShaderId::Mesh, variant)
            } else {
                self.scene_mesh_pipeline(variant, viewmodel, medium_mask.is_some())
            }
        };
        rp.set_pipeline(mesh_pipeline(MeshVariant::PLAIN, false));
        rp.set_bind_group(CAMERA_GROUP, &self.camera_skin_bg, &[]);
        rp.set_bind_group(LIGHTS_GROUP, &self.lights_bg, &[]);
        rp.set_bind_group(SUN_GROUP, &sun_bg, &[]);
        rp.set_bind_group(ENV_GROUP, &env_bg, &[]);
        let mut variant = MeshVariant::PLAIN;
        let mut viewmodel = false;
        for draw in &self.mesh_draws {
            if (draw.variant(), draw.viewmodel) != (variant, viewmodel) {
                if draw.viewmodel != viewmodel {
                    rp.set_bind_group(CAMERA_GROUP, self.camera_group_for(draw.viewmodel), &[]);
                }
                (variant, viewmodel) = (draw.variant(), draw.viewmodel);
                rp.set_pipeline(mesh_pipeline(variant, viewmodel));
            }
            let mb = self.r.mesh_of(draw.shape);
            // Group 4 is the per-draw material. A procedural primitive has no material document, so it
            // binds the all-defaults group whose zero `flags` keep the shader on its untextured path.
            rp.set_bind_group(MATERIAL_GROUP, &self.r.default_material_bg, &[]);
            rp.set_vertex_buffer(0, mb.buffer.slice(..));
            let DrawSource {
                instances,
                bytes,
                indirect,
            } = draw.source(culled, 0);
            rp.set_vertex_buffer(1, instances.slice(bytes));
            match indirect {
                Some((args, at)) => rp.draw_indirect(args, at),
                None => rp.draw(0..mb.vertex_count, 0..draw.count),
            }
        }

        // Asset meshes — same pipeline/bind groups, but an indexed instanced draw, and the group-4
        // material of the mesh being drawn.
        for draw in &self.mesh_asset_draws {
            if (draw.variant(), draw.viewmodel) != (variant, viewmodel) {
                if draw.viewmodel != viewmodel {
                    rp.set_bind_group(CAMERA_GROUP, self.camera_group_for(draw.viewmodel), &[]);
                }
                (variant, viewmodel) = (draw.variant(), draw.viewmodel);
                rp.set_pipeline(mesh_pipeline(variant, viewmodel));
            }
            for level in 0..draw.level_count(culled, 0) {
                let mesh = draw.level(level);
                if mesh.index_count == 0 {
                    continue;
                }
                rp.set_bind_group(MATERIAL_GROUP, &mesh.material_bg, &[]);
                rp.set_vertex_buffer(0, mesh.vertices.slice(..));
                let DrawSource {
                    instances,
                    bytes,
                    indirect,
                } = draw.source(culled, 0, level);
                rp.set_vertex_buffer(1, instances.slice(bytes));
                rp.set_index_buffer(mesh.indices.slice(..), wgpu::IndexFormat::Uint32);
                match indirect {
                    Some((args, at)) => rp.draw_indexed_indirect(args, at),
                    None => rp.draw_indexed(0..mesh.index_count, 0, 0..draw.count),
                }
            }
        }

        // The ground, after the meshes, through the twin matching the pass's targets: a probe
        // capture's, the medium mask's or the plain one. A gun may have left its own camera bound.
        if let Some(terrain) = &self.terrain {
            rp.set_bind_group(CAMERA_GROUP, &self.camera_skin_bg, &[]);
            let kind = if emissive.is_some() {
                CameraTerrain::Capture
            } else if medium_mask.is_some() {
                CameraTerrain::Medium
            } else {
                CameraTerrain::Scene
            };
            let pipeline = self.r.camera_terrain_pipeline(terrain, kind);
            terrain.draw(&mut rp, pipeline, terrain.main.clone());
        }
    }

    /// The reflections pass: a fullscreen additive draw over the opaque scene, reading its normal,
    /// specular and depth targets (the pass's declared read order, which is the shader's binding
    /// order), then the sky cube, BRDF LUT and probe volume, and the probe cubes, list and masks. It adds the
    /// indirect specular: SSR over probes over the sky.
    fn record_reflections(&self, pass: &mut RecordedPass<'_>) {
        // The relight table is the last read, present only with probes. With SSR on the graph gives
        // the pass a second colour target, `refl_fill`.
        let relit = self.probe_relight.is_some();
        let split = pass.colors().len() == 2;
        let mut env = self.resolved_env.params;
        env[3] = self.gi_strengths.sky_visibility;
        let uniform = shader_gen::Reflections {
            inv_view_proj: self.reflection_space.inv_view_proj.to_cols_array_2d(),
            cam_pos: self.reflection_space.cam_pos.extend(1.0).to_array(),
            eye_offset: self.reflection_space.offset.extend(0.0).to_array(),
            env,
            gi_origin: self.resolved_gi.origin,
            gi_scale: self.resolved_gi.scale,
            view_forward: self.view_forward,
            overcast: self.resolved_env.overcast,
        };
        let uniform_buf = init_buffer(
            pass.device,
            wgpu::BufferUsages::UNIFORM,
            bytemuck::bytes_of(&uniform),
        );
        let bind_group = pass.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("reflections bind group"),
            layout: self.r.layouts.get(LayoutId::Reflections),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: shader_gen::REFL_NORMAL_BINDING,
                    resource: wgpu::BindingResource::TextureView(pass.inputs[0]),
                },
                wgpu::BindGroupEntry {
                    binding: shader_gen::REFL_SPECULAR_BINDING,
                    resource: wgpu::BindingResource::TextureView(pass.inputs[1]),
                },
                wgpu::BindGroupEntry {
                    binding: shader_gen::REFL_DEPTH_BINDING,
                    resource: wgpu::BindingResource::TextureView(pass.inputs[2]),
                },
                wgpu::BindGroupEntry {
                    binding: shader_gen::REFL_SKY_CUBE_BINDING,
                    resource: wgpu::BindingResource::TextureView(&self.resolved_env.specular),
                },
                wgpu::BindGroupEntry {
                    binding: shader_gen::REFL_BRDF_LUT_BINDING,
                    resource: wgpu::BindingResource::TextureView(&self.resolved_env.brdf),
                },
                wgpu::BindGroupEntry {
                    binding: shader_gen::REFL_GI_BINDING,
                    resource: wgpu::BindingResource::TextureView(&self.resolved_gi.probes),
                },
                wgpu::BindGroupEntry {
                    binding: shader_gen::REFL_SAMP_BINDING,
                    resource: wgpu::BindingResource::Sampler(&self.r.linear_sampler),
                },
                wgpu::BindGroupEntry {
                    binding: shader_gen::REFL_PROBE_CUBES_BINDING,
                    resource: wgpu::BindingResource::TextureView(
                        self.probe_cube_view
                            .as_ref()
                            .unwrap_or(&self.r.fallback_probe_cubes),
                    ),
                },
                wgpu::BindGroupEntry {
                    binding: shader_gen::PROBE_LIST_BINDING,
                    resource: self.probe_list_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: shader_gen::PROBE_MASK_BINDING,
                    resource: self.probe_mask_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: shader_gen::PROBE_LIVE_BINDING,
                    resource: wgpu::BindingResource::TextureView(if relit {
                        pass.inputs[pass.inputs.len() - 1]
                    } else {
                        self.r.probe_relight.fallback()
                    }),
                },
                wgpu::BindGroupEntry {
                    binding: shader_gen::REFL_PROBE_EMISSIVE_BINDING,
                    resource: wgpu::BindingResource::TextureView(
                        self.probe_emissive_view
                            .as_ref()
                            .unwrap_or(&self.r.fallback_probe_cubes),
                    ),
                },
                wgpu::BindGroupEntry {
                    binding: shader_gen::REFL_PROBE_SUNLIGHT_BINDING,
                    resource: wgpu::BindingResource::TextureView(
                        self.probe_sunlight_view
                            .as_ref()
                            .unwrap_or(&self.r.fallback_probe_cubes),
                    ),
                },
                wgpu::BindGroupEntry {
                    binding: shader_gen::REFLECTIONS_BINDING,
                    resource: uniform_buf.as_entire_binding(),
                },
            ],
        });
        // Load, never clear: the draw adds onto the opaque scene.
        let mut rp = pass.begin();
        rp.set_pipeline(if split {
            self.r.split_pipeline(ShaderId::Reflections)
        } else {
            self.r.pipeline(ShaderId::Reflections)
        });
        rp.set_bind_group(0, &bind_group, &[]);
        rp.draw(0..3, 0..1);
    }

    /// The drop-shadow occlusion pass (present only with a drop shadow): for each caster, every
    /// mesh but its own rendered straight down into the caster's tile of the graph-owned atlas, with
    /// the sun shadow's pipelines (depth-only, plus the cutout caster for mask meshes) and instance
    /// buffers. Clears depth to 1.0 and **stores** it for the projector pass to sample.
    fn record_drop_shadow_occlusion(&self, pass: &mut RecordedPass<'_>) {
        let depth_view = pass
            .depth
            .expect("the occlusion pass declares a depth attachment");
        let atlas = self
            .occlusion_atlas
            .expect("the occlusion pass is scheduled only with an atlas");
        // One view buffer per caster, paired with the palette a skinned mesh deforms by.
        let view_bgs: Vec<wgpu::BindGroup> = self
            .drop_shadows
            .iter()
            .map(|ds| {
                let view = occlusion_view(ds).to_cols_array_2d();
                let buf = init_buffer(
                    pass.device,
                    wgpu::BufferUsages::UNIFORM,
                    bytemuck::bytes_of(&view),
                );
                skin_bind_group(
                    pass.device,
                    self.r.layouts.get(LayoutId::ShadowView),
                    SHADOW_VIEW_BINDING,
                    &buf,
                    &self.bone_palette_buf,
                )
            })
            .collect();

        let mut rp = pass.encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("drop_shadow_occlusion"),
            color_attachments: &[],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: depth_view,
                depth_ops: Some(wgpu::Operations {
                    load: wgpu::LoadOp::Clear(1.0),
                    store: wgpu::StoreOp::Store,
                }),
                stencil_ops: None,
            }),
            timestamp_writes: pass.timestamp_writes(),
            occlusion_query_set: None,
            multiview_mask: None,
        });

        let mut bound = CasterPipeline::default();
        rp.set_pipeline(self.caster_pipeline(bound));
        for (index, (ds, view_bg)) in self.drop_shadows.iter().zip(&view_bgs).enumerate() {
            let (x, y) = atlas.tile_origin(index);
            let tile = atlas.tile;
            rp.set_viewport(x as f32, y as f32, tile as f32, tile as f32, 0.0, 1.0);
            rp.set_scissor_rect(x, y, tile, tile);
            rp.set_bind_group(SHADOW_VIEW_GROUP, view_bg, &[]);
            self.draw_casters(
                &mut rp,
                |s| kept_ranges(s, &ds.exclude),
                None,
                &mut bound,
                Casters::Shadow,
            );
        }
    }

    /// The local-light shadow pass (present only when a light is granted a view): each granted view
    /// drawn depth-only (plus the cutout caster for mask meshes) into its tile of the graph-owned
    /// atlas, with the sun shadow's pipelines and instance buffers. The GPU cull compacts the casters of
    /// each view (a skinned instance by its posed joint bounds, always when its asset has none); a view
    /// past the cull's capacity draws every caster. Clears depth to 1.0, so an ungranted tile reads as
    /// unoccluded. The sun's pass is untouched.
    fn record_local_shadow(&self, pass: &mut RecordedPass<'_>) {
        let culled = culled_buffers(pass.buffer_reads, self.cull.as_ref());
        let depth_view = pass
            .depth
            .expect("the local shadow pass declares a depth attachment");
        let plan = self
            .local_shadow
            .as_ref()
            .expect("the local shadow pass is scheduled only with a plan");
        let view_bgs: Vec<wgpu::BindGroup> = plan
            .views
            .iter()
            .map(|view| self.shadow_view_bind_group(pass.device, view.light_space))
            .collect();

        let mut rp = pass.encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("local_shadow"),
            color_attachments: &[],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: depth_view,
                depth_ops: Some(wgpu::Operations {
                    load: wgpu::LoadOp::Clear(1.0),
                    store: wgpu::StoreOp::Store,
                }),
                stencil_ops: None,
            }),
            timestamp_writes: pass.timestamp_writes(),
            occlusion_query_set: None,
            multiview_mask: None,
        });

        let mut bound = CasterPipeline::default();
        rp.set_pipeline(self.caster_pipeline(bound));
        for (index, (view, view_bg)) in plan.views.iter().zip(&view_bgs).enumerate() {
            let rect = view.rect;
            rp.set_viewport(
                rect.x as f32,
                rect.y as f32,
                rect.size as f32,
                rect.size as f32,
                0.0,
                1.0,
            );
            rp.set_scissor_rect(rect.x, rect.y, rect.size, rect.size);
            rp.set_bind_group(SHADOW_VIEW_GROUP, view_bg, &[]);
            self.draw_casters(
                &mut rp,
                all_ranges,
                culled.map(|c| (c, self.local_cull_base + index as u32)),
                &mut bound,
                Casters::Shadow,
            );
        }
    }

    /// The `ShadowView` bind group for one light-space matrix: a fresh uniform paired with the scene
    /// pass's bone palette, so a skinned mesh casts its deformed shadow.
    fn shadow_view_bind_group(&self, device: &wgpu::Device, light_space: Mat4) -> wgpu::BindGroup {
        let uniform = shader_gen::ShadowView {
            light_space: light_space.to_cols_array_2d(),
        };
        let buf = init_buffer(
            device,
            wgpu::BufferUsages::UNIFORM,
            bytemuck::bytes_of(&uniform),
        );
        skin_bind_group(
            device,
            self.r.layouts.get(LayoutId::ShadowView),
            SHADOW_VIEW_BINDING,
            &buf,
            &self.bone_palette_buf,
        )
    }

    /// `ranges` for a draw's `sources`, minus the instances `which` excludes. The list is empty
    /// when every instance is in, so the common path is `ranges` untouched.
    fn casting(
        &self,
        sources: &[u32],
        ranges: &impl Fn(&[u32]) -> Vec<std::ops::Range<u32>>,
        which: Casters,
    ) -> Vec<std::ops::Range<u32>> {
        let kept = ranges(sources);
        let casts = match which {
            Casters::Shadow => &self.casts,
            Casters::Rain => &self.rain_casts,
        };
        if casts.is_empty() {
            kept
        } else {
            crate::cull::casting_ranges(kept, sources, casts)
        }
    }

    /// The one caster loop behind all four shadow passes. `ranges` maps a draw's `sources` to the
    /// instance ranges a direct draw covers; `cull` is the cull pass's output and the view this pass
    /// draws, which replaces `ranges` for a world draw (the GPU cull already dropped what the view
    /// misses and the non-casters). A viewmodel draw, a view past the cull's capacity and a pass
    /// without a cull draw directly. `bound` tracks which caster pipeline is bound across calls.
    /// Primitives first, then assets; a mask asset binds its own material before each draw.
    fn draw_casters(
        &self,
        rp: &mut wgpu::RenderPass<'_>,
        ranges: impl Fn(&[u32]) -> Vec<std::ops::Range<u32>>,
        cull: Option<(Culled<'_>, u32)>,
        bound: &mut CasterPipeline,
        which: Casters,
    ) {
        let (culled, view) = cull.map_or((None, 0), |(culled, view)| (Some(culled), view));
        // The ranges a direct draw covers, `None` when it has none; an indirect draw needs no list.
        let direct = |sources: &[u32], indirect: bool| {
            let kept = if indirect {
                Vec::new()
            } else {
                self.casting(sources, &ranges, which)
            };
            (indirect || !kept.is_empty()).then_some(kept)
        };
        for draw in &self.mesh_draws {
            let source = draw.source(culled, view);
            let kept = direct(&draw.sources, source.indirect.is_some());
            if kept.is_none() {
                continue;
            }
            if draw.caster() != *bound {
                *bound = draw.caster();
                rp.set_pipeline(self.caster_pipeline(*bound));
            }
            let mb = self.r.mesh_of(draw.shape);
            rp.set_vertex_buffer(0, mb.buffer.slice(..));
            rp.set_vertex_buffer(1, source.instances.slice(source.bytes));
            match source.indirect {
                Some((args, at)) => rp.draw_indirect(args, at),
                None => {
                    for range in kept.into_iter().flatten() {
                        rp.draw(0..mb.vertex_count, range);
                    }
                }
            }
        }
        for draw in &self.mesh_asset_draws {
            for level in 0..draw.level_count(culled, view) {
                let mesh = draw.level(level);
                if mesh.index_count == 0 {
                    continue;
                }
                let source = draw.source(culled, view, level);
                let kept = direct(&draw.sources, source.indirect.is_some());
                if kept.is_none() {
                    continue;
                }
                if draw.caster() != *bound {
                    *bound = draw.caster();
                    rp.set_pipeline(self.caster_pipeline(*bound));
                }
                if bound.cutout {
                    rp.set_bind_group(MATERIAL_GROUP, &mesh.material_bg, &[]);
                }
                rp.set_vertex_buffer(0, mesh.vertices.slice(..));
                rp.set_vertex_buffer(1, source.instances.slice(source.bytes));
                rp.set_index_buffer(mesh.indices.slice(..), wgpu::IndexFormat::Uint32);
                match source.indirect {
                    Some((args, at)) => rp.draw_indexed_indirect(args, at),
                    None => {
                        for range in kept.into_iter().flatten() {
                            rp.draw_indexed(0..mesh.index_count, 0, range);
                        }
                    }
                }
            }
        }
    }

    /// The sun pass of a cascaded frame: each fitted cascade drawn into its tile of the atlas,
    /// row-major, depth-only (plus the cutout caster for mask meshes), with its own matrix and the casters
    /// the GPU cull keeps for its box (a skinned instance by its posed joint bounds). Clears depth to
    /// 1.0, so a tile no cascade fills reads as unoccluded.
    fn record_sun_cascades(&self, pass: &mut RecordedPass<'_>, cascades: &SunCascades) {
        let culled = culled_buffers(pass.buffer_reads, self.cull.as_ref());
        let depth_view = pass
            .depth
            .expect("the shadow pass declares a depth attachment");
        let view_bgs: Vec<wgpu::BindGroup> = cascades.cascades[..cascades.count as usize]
            .iter()
            .map(|cascade| self.shadow_view_bind_group(pass.device, cascade.light_space))
            .collect();
        let split =
            self.r.split_sun_cascades.get() && pass.sub_pass_capacity() >= cascades.count as usize;
        if split {
            // Depth-only with a depth test: one pass per tile keeps the same minimum. The atlas
            // clear is its own untimed pass first, so a tile no cascade fills still reads as
            // unoccluded and no tile's time carries the clear.
            drop(begin_sun_atlas_pass(
                pass.encoder,
                depth_view,
                wgpu::LoadOp::Clear(1.0),
                None,
            ));
            for (index, view_bg) in view_bgs.iter().enumerate() {
                pass.record_sub_pass(&format!("cascade_{index}"), |pass, writes| {
                    let mut rp =
                        begin_sun_atlas_pass(pass.encoder, depth_view, wgpu::LoadOp::Load, writes);
                    let mut bound = CasterPipeline::default();
                    rp.set_pipeline(self.caster_pipeline(bound));
                    self.draw_sun_tile(&mut rp, cascades, index, view_bg, culled, &mut bound);
                });
            }
            return;
        }

        let writes = pass.timestamp_writes();
        let mut rp =
            begin_sun_atlas_pass(pass.encoder, depth_view, wgpu::LoadOp::Clear(1.0), writes);
        let mut bound = CasterPipeline::default();
        rp.set_pipeline(self.caster_pipeline(bound));
        for (index, view_bg) in view_bgs.iter().enumerate() {
            self.draw_sun_tile(&mut rp, cascades, index, view_bg, culled, &mut bound);
        }
    }

    /// One cascade's tile of the sun atlas: its viewport and scissor, its view group, and the casters
    /// the GPU cull keeps for its box.
    fn draw_sun_tile(
        &self,
        rp: &mut wgpu::RenderPass<'_>,
        cascades: &SunCascades,
        index: usize,
        view_bg: &wgpu::BindGroup,
        culled: Option<Culled<'_>>,
        bound: &mut CasterPipeline,
    ) {
        let tile = self.sun_tile;
        let (column, row) = sun_atlas_tile(cascades.count, index as u32);
        let (x, y) = (column * tile, row * tile);
        rp.set_viewport(x as f32, y as f32, tile as f32, tile as f32, 0.0, 1.0);
        rp.set_scissor_rect(x, y, tile, tile);
        rp.set_bind_group(SHADOW_VIEW_GROUP, view_bg, &[]);
        self.draw_casters(
            rp,
            all_ranges,
            culled.map(|c| (c, SUN_CULL_VIEW + index as u32)),
            bound,
            Casters::Shadow,
        );
        self.draw_terrain_casters(rp, index);
        // The next tile's casters bind a pipeline only when theirs differs from `bound`.
        rp.set_pipeline(self.caster_pipeline(*bound));
    }

    /// The decal receiver-id pass (present only when a decal lists a mesh): the listed meshes redrawn
    /// into the `decal_receivers` target, cleared to 0, each fragment writing its mesh index + 1
    /// where its depth matches `scene_depth`. `R32Float` holds an integer exactly below 2^24, so the
    /// index is exact for any scene a frame can hold. A list holding [`TERRAIN_RECEIVER`] redraws the
    /// camera's terrain patches too.
    fn record_decal_receivers(&self, pass: &mut RecordedPass<'_>) {
        let layout = self.r.layouts.get(LayoutId::DecalReceiver);
        let receivers = &self.decals.receivers;
        let draw_bgs = self.listed_bind_groups(pass, receivers, receivers, layout, None);

        let listed_ground = self
            .decals
            .receivers
            .binary_search(&TERRAIN_RECEIVER)
            .is_ok();
        let ground = self
            .terrain
            .as_ref()
            .filter(|_| listed_ground)
            .map(|terrain| {
                let bind_group = pass.device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("terrain receiver bind group"),
                    layout: self.r.layouts.get(LayoutId::TerrainReceiver),
                    entries: &[wgpu::BindGroupEntry {
                        binding: shader_gen::RECV_DEPTH_BINDING,
                        resource: wgpu::BindingResource::TextureView(pass.inputs[0]),
                    }],
                });
                (terrain, bind_group)
            });

        let buffer_reads = pass.buffer_reads;
        let mut rp = pass.begin_clear(wgpu::Color::TRANSPARENT);
        self.draw_listed(
            &mut rp,
            buffer_reads,
            &self.decals.receivers,
            &draw_bgs,
            ShaderId::DecalReceiver,
        );
        if let Some((terrain, bind_group)) = &ground {
            rp.set_bind_group(1, bind_group, &[]);
            let pipeline = self
                .r
                .camera_terrain_pipeline(terrain, CameraTerrain::Receiver);
            terrain.draw(&mut rp, pipeline, terrain.main.clone());
        }
    }

    /// One group-1 bind group per mesh draw (`None` for a draw holding no listed mesh), for a redraw
    /// of the meshes in `listed` (ascending): the fragment of a listed instance reads its entry of
    /// `values`, parallel to `listed`. `extra` is bound after the shared four.
    fn listed_bind_groups(
        &self,
        pass: &RecordedPass<'_>,
        listed: &[u32],
        values: &[u32],
        layout: &wgpu::BindGroupLayout,
        extra: Option<(u32, &wgpu::Buffer)>,
    ) -> Vec<Option<wgpu::BindGroup>> {
        let culled = culled_buffers(pass.buffer_reads, self.cull.as_ref());
        let sources_of_draws = self
            .mesh_draws
            .iter()
            .map(|d| d.sources.as_slice())
            .chain(self.mesh_asset_draws.iter().map(|d| d.sources.as_slice()));
        let (ids, bases) = listed_ids(sources_of_draws, listed, values);
        if bases.iter().all(Option::is_none) {
            return bases.iter().map(|_| None).collect();
        }
        let ids_buf = init_buffer(
            pass.device,
            wgpu::BufferUsages::STORAGE,
            &storage_bytes(&ids),
        );
        // Where each draw's instances come from: an asset draw with a chain redraws the levels the
        // cull selected for the camera, so the redraw's depth is the scene pass's; the rest redraw
        // their own packed instances.
        let chained = |draw: &MeshAssetDraw| culled.filter(|_| draw.level_count(culled, 0) > 1);
        let draw_inputs: Vec<(&wgpu::Buffer, Option<u32>)> = self
            .mesh_draws
            .iter()
            .map(|d| (&d.instances, None))
            .chain(self.mesh_asset_draws.iter().map(|d| match chained(d) {
                Some(c) => (c.instances(), Some(d.first)),
                None => (&d.instances, None),
            }))
            .collect();
        bases
            .iter()
            .zip(&draw_inputs)
            .map(|(&base, &(instances, culled_first))| {
                let base = base?;
                let uniform = shader_gen::RecvDraw {
                    base,
                    culled: u32::from(culled_first.is_some()),
                    inst_first: culled_first.unwrap_or(0),
                    pad0: 0,
                };
                let buf = init_buffer(
                    pass.device,
                    wgpu::BufferUsages::UNIFORM,
                    bytemuck::bytes_of(&uniform),
                );
                let mut entries = vec![
                    wgpu::BindGroupEntry {
                        binding: shader_gen::RECV_DEPTH_BINDING,
                        resource: wgpu::BindingResource::TextureView(pass.inputs[0]),
                    },
                    wgpu::BindGroupEntry {
                        binding: shader_gen::RECV_IDS_BINDING,
                        resource: ids_buf.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: shader_gen::RECV_DRAW_BINDING,
                        resource: buf.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: shader_gen::RECV_INSTANCES_BINDING,
                        resource: instances.as_entire_binding(),
                    },
                ];
                entries.extend(extra.map(|(binding, buffer)| wgpu::BindGroupEntry {
                    binding,
                    resource: buffer.as_entire_binding(),
                }));
                Some(pass.device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("listed redraw bind group"),
                    layout,
                    entries: &entries,
                }))
            })
            .collect()
    }

    /// Redraws the listed meshes with `id`'s pipelines, each draw under its group from
    /// [`listed_bind_groups`](Self::listed_bind_groups).
    fn draw_listed(
        &self,
        rp: &mut wgpu::RenderPass<'_>,
        buffer_reads: &[&wgpu::Buffer],
        listed: &[u32],
        draw_bgs: &[Option<wgpu::BindGroup>],
        id: ShaderId,
    ) {
        let culled = culled_buffers(buffer_reads, self.cull.as_ref());
        let chained = |draw: &MeshAssetDraw| culled.filter(|_| draw.level_count(culled, 0) > 1);
        rp.set_pipeline(self.r.pipeline(id));
        rp.set_bind_group(CAMERA_GROUP, &self.camera_skin_bg, &[]);
        let mut variant = MeshVariant::PLAIN;
        let mut draw_bgs = draw_bgs.iter();
        for draw in &self.mesh_draws {
            let draw_bg = draw_bgs.next().expect("one bind group per draw");
            let Some(draw_bg) = draw_bg else { continue };
            if draw.viewmodel {
                continue;
            }
            let kept = only_ranges(&draw.sources, listed);
            if draw.variant() != variant {
                variant = draw.variant();
                rp.set_pipeline(self.mesh_pipeline(id, variant));
            }
            rp.set_bind_group(1, draw_bg, &[]);
            rp.set_bind_group(MATERIAL_GROUP, &self.r.default_material_bg, &[]);
            let mb = self.r.mesh_of(draw.shape);
            rp.set_vertex_buffer(0, mb.buffer.slice(..));
            rp.set_vertex_buffer(1, draw.instances.slice(draw.instance_bytes()));
            for range in kept {
                rp.draw(0..mb.vertex_count, range);
            }
        }
        for draw in &self.mesh_asset_draws {
            let draw_bg = draw_bgs.next().expect("one bind group per draw");
            let Some(draw_bg) = draw_bg else { continue };
            if draw.viewmodel {
                continue;
            }
            if draw.variant() != variant {
                variant = draw.variant();
                rp.set_pipeline(self.mesh_pipeline(id, variant));
            }
            rp.set_bind_group(1, draw_bg, &[]);
            if let Some(culled) = chained(draw) {
                for level in 0..draw.level_count(Some(culled), 0) {
                    let mesh = draw.level(level);
                    if mesh.index_count == 0 {
                        continue;
                    }
                    let DrawSource {
                        instances,
                        bytes,
                        indirect,
                    } = draw.source(Some(culled), 0, level);
                    let (args, at) = indirect.expect("a chained draw is culled");
                    rp.set_bind_group(MATERIAL_GROUP, &mesh.material_bg, &[]);
                    rp.set_vertex_buffer(0, mesh.vertices.slice(..));
                    rp.set_vertex_buffer(1, instances.slice(bytes));
                    rp.set_index_buffer(mesh.indices.slice(..), wgpu::IndexFormat::Uint32);
                    rp.draw_indexed_indirect(args, at);
                }
                continue;
            }
            let kept = only_ranges(&draw.sources, listed);
            rp.set_bind_group(MATERIAL_GROUP, &draw.mesh.material_bg, &[]);
            rp.set_vertex_buffer(0, draw.mesh.vertices.slice(..));
            rp.set_vertex_buffer(1, draw.instances.slice(draw.instance_bytes()));
            rp.set_index_buffer(draw.mesh.indices.slice(..), wgpu::IndexFormat::Uint32);
            for range in kept {
                rp.draw_indexed(0..draw.mesh.index_count, 0, range);
            }
        }
    }

    /// The projector pass (present with a drop shadow or a decal): one cube volume per instance, reading
    /// `[scene_depth, surface_normal, scene_normal?, drop_shadow_occlusion?, decal_receivers?]` and
    /// painting into `scene`. The decals draw first, in scene order and one draw per batch; every
    /// drop shadow draws after them, so a shadow darkens a decal's glow too.
    fn record_projector(&self, pass: &mut RecordedPass<'_>) {
        let drop_instances: Vec<shader_gen::Projector> = match self.occlusion_atlas {
            Some(atlas) => self
                .drop_shadows
                .iter()
                .enumerate()
                .map(|(index, ds)| projector_instance(ds, &atlas, index))
                .collect(),
            None => Vec::new(),
        };
        let mut optional_inputs = pass.inputs[2..].iter().copied();
        // With lit decals the pass reads the painted `lit_normal` at slot 1 and the unpainted
        // `scene_normal` next; otherwise the one normal target serves both bindings.
        let scene_normal = if !self.lit_painted() {
            pass.inputs[1]
        } else {
            optional_inputs
                .next()
                .expect("the projector reads scene_normal beside lit_normal")
        };
        let occlusion = if self.occlusion_atlas.is_some() {
            optional_inputs
                .next()
                .expect("the projector reads the occlusion atlas")
        } else {
            &self.r.fallback_shadow.view
        };
        let receivers = if self.decals.receivers.is_empty() {
            &self.r.fallback_receivers.view
        } else {
            optional_inputs
                .next()
                .expect("the projector reads the receiver ids")
        };
        let instance_buf = init_buffer(
            pass.device,
            wgpu::BufferUsages::STORAGE,
            &storage_bytes(&drop_instances),
        );
        let decal_buf = init_buffer(
            pass.device,
            wgpu::BufferUsages::STORAGE,
            &storage_bytes(&self.decals.instances),
        );
        let receiver_ids_buf = init_buffer(
            pass.device,
            wgpu::BufferUsages::STORAGE,
            &storage_bytes(&self.decals.receiver_ids),
        );
        let uniform = shader_gen::ProjectorParams {
            view_proj: self.view_proj.to_cols_array_2d(),
            inv_view_proj: self.inv_view_proj.to_cols_array_2d(),
            flags: [f32::from(self.lit_painted()), 0.0, 0.0, 0.0],
        };
        let uniform_buf = init_buffer(
            pass.device,
            wgpu::BufferUsages::UNIFORM,
            bytemuck::bytes_of(&uniform),
        );
        let bind_group = pass.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("projector bind group"),
            layout: self.r.layouts.get(LayoutId::Projector),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: shader_gen::PROJ_DEPTH_BINDING,
                    resource: wgpu::BindingResource::TextureView(pass.inputs[0]),
                },
                wgpu::BindGroupEntry {
                    binding: shader_gen::PROJ_NORMAL_BINDING,
                    resource: wgpu::BindingResource::TextureView(pass.inputs[1]),
                },
                wgpu::BindGroupEntry {
                    binding: shader_gen::PROJ_OCCLUSION_BINDING,
                    resource: wgpu::BindingResource::TextureView(occlusion),
                },
                wgpu::BindGroupEntry {
                    binding: shader_gen::PROJ_PARAMS_BINDING,
                    resource: uniform_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: shader_gen::PROJECTORS_BINDING,
                    resource: instance_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: shader_gen::PROJ_RECEIVERS_BINDING,
                    resource: wgpu::BindingResource::TextureView(receivers),
                },
                wgpu::BindGroupEntry {
                    binding: shader_gen::PROJ_DECALS_BINDING,
                    resource: decal_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: shader_gen::PROJ_RECEIVER_IDS_BINDING,
                    resource: receiver_ids_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: shader_gen::PROJ_SCENE_NORMAL_BINDING,
                    resource: wgpu::BindingResource::TextureView(scene_normal),
                },
            ],
        });
        let map_group = |view: &wgpu::TextureView, wrap: TextureWrap| {
            let sampler = match wrap {
                TextureWrap::Repeat => &self.r.material_sampler_repeat,
                TextureWrap::Clamp => &self.r.material_sampler_clamp,
                TextureWrap::Mirror => &self.r.material_sampler_mirror,
            };
            pass.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("projector map bind group"),
                layout: self.r.layouts.get(LayoutId::ProjectorMap),
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: shader_gen::PROJ_MAP_BINDING,
                        resource: wgpu::BindingResource::TextureView(view),
                    },
                    wgpu::BindGroupEntry {
                        binding: shader_gen::PROJ_MAP_SAMP_BINDING,
                        resource: wgpu::BindingResource::Sampler(sampler),
                    },
                ],
            })
        };
        let white_bg = map_group(&self.r.white.view, TextureWrap::Clamp);
        let decal_bgs: Vec<wgpu::BindGroup> = self
            .decals
            .draws
            .iter()
            .map(|draw| match &draw.map {
                Some((texture, wrap)) => map_group(&texture.view, *wrap),
                None => white_bg.clone(),
            })
            .collect();
        // Load, never clear: the draws paint into the lit scene.
        let mut rp = pass.begin();
        rp.set_bind_group(0, &bind_group, &[]);
        for (draw, map_bg) in self.decals.draws.iter().zip(&decal_bgs) {
            rp.set_pipeline(self.r.decal_pipeline(draw.blend));
            rp.set_bind_group(1, map_bg, &[]);
            rp.draw(0..36, draw.range.clone());
        }
        if !drop_instances.is_empty() {
            rp.set_pipeline(self.r.pipeline(ShaderId::Projector));
            rp.set_bind_group(1, &white_bg, &[]);
            rp.draw(0..36, 0..drop_instances.len() as u32);
        }
    }

    /// Whether the lit decal pass paints this frame, so later readers take `lit_normal`.
    fn lit_painted(&self) -> bool {
        !self.decals.lit_instances.is_empty() || !self.ribbons.is_empty()
    }

    /// The lit decal pass (present with an `alpha` or `coat` decal): one box volume per decal, shaded
    /// with the mesh lighting into `scene`, between the opaque pass and the reflections. It reads
    /// `[scene_depth, scene_normal, decal_receivers?]` and then the scene pass's own tail (shadow map?,
    /// AO?, dynamic GI?, local-light atlas?), which `shading_groups` unpacks.
    ///
    /// The pass writes `scene`, the `lit_normal` copy of the receiver's normal and roughness with the
    /// paint blended in, and `scene_specular`'s F0, so the reflections see the paint as a surface. A
    /// fullscreen copy fills `lit_normal` first.
    ///
    /// The draw order is the lit decals' `(layer, EntityId)` order; the multiply and add decals and the
    /// drop shadows draw after, in the projector. Each decal is two draws, a base and a finish, for its
    /// own instance, so a later decal blends over an earlier one's result: never batch them over a run.
    /// The batches only choose the map bind group.
    fn record_decals_lit(&self, pass: &mut RecordedPass<'_>) {
        let has_receivers = !self.decals.receivers.is_empty();
        let head = 2 + usize::from(has_receivers);
        let receivers = if has_receivers {
            pass.inputs[2]
        } else {
            &self.r.fallback_receivers.view
        };
        // A rain frame reads the occlusion map last, after the shading tail.
        let (tail, wet_map) = match &self.wet {
            Some(_) => {
                let (map, tail) = pass.inputs[head..].split_last().expect(
                    "a rain frame schedules the occlusion map as the lit decals' last read",
                );
                (tail, *map)
            }
            None => (&pass.inputs[head..], &self.r.fallback_shadow.view),
        };
        let (sun_bg, env_bg) = self.shading_groups(
            pass.device,
            tail,
            self.has_ao,
            WetInput::Decal(self.wet.as_ref()),
            None,
        );
        let decal_buf = init_buffer(
            pass.device,
            wgpu::BufferUsages::STORAGE,
            &storage_bytes(&self.decals.lit_instances),
        );
        let receiver_ids_buf = init_buffer(
            pass.device,
            wgpu::BufferUsages::STORAGE,
            &storage_bytes(&self.decals.lit_receiver_ids),
        );
        let uniform = shader_gen::LitParams {
            inv_view_proj: self.inv_view_proj.to_cols_array_2d(),
        };
        let uniform_buf = init_buffer(
            pass.device,
            wgpu::BufferUsages::UNIFORM,
            bytemuck::bytes_of(&uniform),
        );
        let sampler_for = |wrap: TextureWrap| match wrap {
            TextureWrap::Repeat => &self.r.material_sampler_repeat,
            TextureWrap::Clamp => &self.r.material_sampler_clamp,
            TextureWrap::Mirror => &self.r.material_sampler_mirror,
        };
        // A missing map binds a 1×1 white: exact as a factor for the base colour and the
        // metallic-roughness, and never read for the normal, whose instance flag is off.
        let map_of = |map: &Option<(GpuTexture, TextureWrap)>, fallback: &GpuTexture| match map {
            Some((texture, wrap)) => (texture.view.clone(), sampler_for(*wrap)),
            None => (fallback.view.clone(), sampler_for(TextureWrap::Clamp)),
        };
        let batch_bgs: Vec<wgpu::BindGroup> = self
            .decals
            .lit_draws
            .iter()
            .map(|draw| {
                let (base, base_samp) = map_of(&draw.map, &self.r.white);
                let white_linear = &self.r.material_defaults.white_linear;
                let (normal, normal_samp) = map_of(&draw.normal, white_linear);
                let (mr, mr_samp) = map_of(&draw.metallic_roughness, white_linear);
                pass.device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("lit decal bind group"),
                    layout: self.r.layouts.get(LayoutId::DecalLit),
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: shader_gen::LIT_DEPTH_BINDING,
                            resource: wgpu::BindingResource::TextureView(pass.inputs[0]),
                        },
                        wgpu::BindGroupEntry {
                            binding: shader_gen::LIT_SURFACE_BINDING,
                            resource: wgpu::BindingResource::TextureView(pass.inputs[1]),
                        },
                        wgpu::BindGroupEntry {
                            binding: shader_gen::LIT_RECEIVERS_BINDING,
                            resource: wgpu::BindingResource::TextureView(receivers),
                        },
                        wgpu::BindGroupEntry {
                            binding: shader_gen::LIT_PARAMS_BINDING,
                            resource: uniform_buf.as_entire_binding(),
                        },
                        wgpu::BindGroupEntry {
                            binding: shader_gen::LIT_DECALS_BINDING,
                            resource: decal_buf.as_entire_binding(),
                        },
                        wgpu::BindGroupEntry {
                            binding: shader_gen::LIT_RECEIVER_IDS_BINDING,
                            resource: receiver_ids_buf.as_entire_binding(),
                        },
                        wgpu::BindGroupEntry {
                            binding: shader_gen::LIT_BASE_MAP_BINDING,
                            resource: wgpu::BindingResource::TextureView(&base),
                        },
                        wgpu::BindGroupEntry {
                            binding: shader_gen::LIT_BASE_SAMP_BINDING,
                            resource: wgpu::BindingResource::Sampler(base_samp),
                        },
                        wgpu::BindGroupEntry {
                            binding: shader_gen::LIT_NORMAL_MAP_BINDING,
                            resource: wgpu::BindingResource::TextureView(&normal),
                        },
                        wgpu::BindGroupEntry {
                            binding: shader_gen::LIT_NORMAL_SAMP_BINDING,
                            resource: wgpu::BindingResource::Sampler(normal_samp),
                        },
                        wgpu::BindGroupEntry {
                            binding: shader_gen::LIT_MR_MAP_BINDING,
                            resource: wgpu::BindingResource::TextureView(&mr),
                        },
                        wgpu::BindGroupEntry {
                            binding: shader_gen::LIT_MR_SAMP_BINDING,
                            resource: wgpu::BindingResource::Sampler(mr_samp),
                        },
                        wgpu::BindGroupEntry {
                            binding: shader_gen::LIT_WET_MAP_BINDING,
                            resource: wgpu::BindingResource::TextureView(wet_map),
                        },
                    ],
                })
            })
            .collect();
        let ribbon_bgs = surface_ribbon::ribbon_bind_groups(
            self.r.layouts.get(LayoutId::SurfaceRibbon),
            pass.device,
            &self.ribbons,
            pass.inputs[0],
            pass.inputs[1],
            self.inv_view_proj,
        );
        // The draws paint into the lit scene and its F0, so those two load; `lit_normal` is filled
        // whole by the copy below.
        let load = |view| wgpu::RenderPassColorAttachment {
            view,
            depth_slice: None,
            resolve_target: None,
            ops: wgpu::Operations {
                load: wgpu::LoadOp::Load,
                store: wgpu::StoreOp::Store,
            },
        };
        let [scene, lit_normal, specular] = [0, 1, 2].map(|i| pass.colors()[i].view);
        let mut rp = pass.encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("decals_lit"),
            color_attachments: &[
                Some(load(scene)),
                Some(clear_transparent(lit_normal)),
                Some(load(specular)),
            ],
            depth_stencil_attachment: None,
            timestamp_writes: pass.timestamp_writes(),
            occlusion_query_set: None,
            multiview_mask: None,
        });
        rp.set_bind_group(CAMERA_GROUP, &self.camera_bg, &[]);
        rp.set_bind_group(LIGHTS_GROUP, &self.lights_bg, &[]);
        rp.set_bind_group(SUN_GROUP, &sun_bg, &[]);
        rp.set_bind_group(ENV_GROUP, &env_bg, &[]);
        // Every batch binds the same frame inputs, so the first one serves the copy.
        surface_ribbon::draw_ribbons(
            &mut rp,
            self.r.pipelines_of_lit(ShaderId::SurfaceRibbon),
            &self.ribbons,
            &ribbon_bgs,
        );
        if let Some(first) = batch_bgs.first().filter(|_| ribbon_bgs.is_empty()) {
            rp.set_bind_group(shader_gen::LIT_DEPTH_GROUP, first, &[]);
            rp.set_pipeline(self.r.lit_pipeline(LitDraw::Copy));
            rp.draw(0..3, 0..1);
        }
        for (draw, bind_group) in self.decals.lit_draws.iter().zip(&batch_bgs) {
            rp.set_bind_group(shader_gen::LIT_DEPTH_GROUP, bind_group, &[]);
            let stages: &[LitDraw] = match draw.blend {
                ProjectorBlend::Coat => &[LitDraw::CoatBase, LitDraw::CoatFinish],
                _ => &[LitDraw::AlphaBase, LitDraw::AlphaFinish],
            };
            for instance in draw.range.clone() {
                for &stage in stages {
                    rp.set_pipeline(self.r.lit_pipeline(stage));
                    rp.draw(0..36, instance..instance + 1);
                }
            }
        }
    }

    /// The SSR blend: a fullscreen additive draw into `scene`, reading `refl_fill`, the opaque normal,
    /// specular and depth, and the trace (the pass's declared read order, which is the shader's
    /// binding order), then the BRDF LUT.
    fn record_ssr_blend(&self, pass: &mut RecordedPass<'_>) {
        let uniform = shader_gen::SsrBlendParams {
            inv_view_proj: self.reflection_space.inv_view_proj.to_cols_array_2d(),
            cam_pos: self.reflection_space.cam_pos.extend(1.0).to_array(),
            look: [
                crate::ssr_trace::SsrLook::from_post(&self.post).intensity,
                self.viewmodel_slice,
                0.0,
                0.0,
            ],
            view_forward: self.view_forward,
        };
        let uniform_buf = init_buffer(
            pass.device,
            wgpu::BufferUsages::UNIFORM,
            bytemuck::bytes_of(&uniform),
        );
        let bind_group = pass.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("ssr_blend bind group"),
            layout: self.r.layouts.get(LayoutId::SsrBlend),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: shader_gen::BLEND_FILL_BINDING,
                    resource: wgpu::BindingResource::TextureView(pass.inputs[0]),
                },
                wgpu::BindGroupEntry {
                    binding: shader_gen::BLEND_NORMAL_BINDING,
                    resource: wgpu::BindingResource::TextureView(pass.inputs[1]),
                },
                wgpu::BindGroupEntry {
                    binding: shader_gen::BLEND_SPECULAR_BINDING,
                    resource: wgpu::BindingResource::TextureView(pass.inputs[2]),
                },
                wgpu::BindGroupEntry {
                    binding: shader_gen::BLEND_DEPTH_BINDING,
                    resource: wgpu::BindingResource::TextureView(pass.inputs[3]),
                },
                wgpu::BindGroupEntry {
                    binding: shader_gen::BLEND_TRACE_BINDING,
                    resource: wgpu::BindingResource::TextureView(pass.inputs[4]),
                },
                wgpu::BindGroupEntry {
                    binding: shader_gen::BLEND_BRDF_LUT_BINDING,
                    resource: wgpu::BindingResource::TextureView(&self.resolved_env.brdf),
                },
                wgpu::BindGroupEntry {
                    binding: shader_gen::BLEND_SAMP_BINDING,
                    resource: wgpu::BindingResource::Sampler(&self.r.linear_sampler),
                },
                wgpu::BindGroupEntry {
                    binding: shader_gen::BLEND_PARAMS_BINDING,
                    resource: uniform_buf.as_entire_binding(),
                },
            ],
        });
        // Load, never clear: the draw adds onto the lit scene.
        let mut rp = pass.begin();
        rp.set_pipeline(self.r.pipeline(ShaderId::SsrBlend));
        rp.set_bind_group(0, &bind_group, &[]);
        rp.draw(0..3, 0..1);
    }

    /// Everything drawn over the opaque scene: the sky, ground markers, sprites, particles and text,
    /// loading `scene` and `scene_depth` as the opaque pass left them.
    fn record_transparents(&self, pass: &mut RecordedPass<'_>) {
        let depth_view = pass
            .depth
            .expect("the transparents pass declares a depth attachment");
        let target = pass.colors()[0].view;

        // A soft particle samples a copy of the scene depth, taken before the pass opens it; nothing
        // here writes `scene_depth`, so the copy also serves `transparent_depth`.
        if let Some(soft) = self
            .particle_draw
            .as_ref()
            .and_then(|p| p.soft_depth.as_ref())
        {
            let size = depth_view.texture().size();
            pass.encoder.copy_texture_to_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: depth_view.texture(),
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                wgpu::TexelCopyTextureInfo {
                    texture: soft,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                size,
            );
        }

        let cloud_layer =
            (self.sky_bg.is_some() && self.sky_march).then(|| self.cloud_layer_group(pass));

        // A `blend_depth: nearest` group breaks this pass, so `record_blended` may hand back a reopened one.
        let main = blended::MainPass {
            label: "transparents",
            target,
            depth: depth_view,
        };
        let breaks = self.blended_draw.as_ref().map_or(0, |d| d.nearest_groups());
        let mut rp = main.open(pass, wgpu::LoadOp::Load, true, breaks == 0);

        // The procedural sky: a far-depth fullscreen triangle filling the pixels no opaque mesh wrote,
        // emitted only when the scene has an `Environment` (else the clear color shows). Drawn after
        // opaque meshes but before sprites, so alpha sprites blend over the sky, not the clear color.
        if let Some(sky_bg) = &self.sky_bg {
            match (
                self.sky_march,
                self.r.atmosphere_binding(self.atmosphere_sky),
                self.r.cloud_march.get(),
            ) {
                (true, Some(atmosphere), Some(march)) => {
                    rp.set_pipeline(self.r.pipeline(ShaderId::SkyCloudLayer));
                    rp.set_bind_group(ATMOSPHERE_T_LUT_GROUP, atmosphere.bind_group(), &[]);
                    let slab = march.bind_group(
                        &self.r.gpu,
                        self.r.layouts.get(LayoutId::CloudSlab),
                        atmosphere.ambient(),
                        self.atmosphere_sky,
                    );
                    rp.set_bind_group(SLAB_GROUP, slab, &[]);
                    if let Some(layer) = &cloud_layer {
                        rp.set_bind_group(shader_gen::CLOUD_LAYER_GROUP, layer, &[]);
                    }
                }
                (false, Some(atmosphere), _) if self.atmosphere_sky => {
                    rp.set_pipeline(self.r.pipeline(ShaderId::SkyAtmosphere));
                    rp.set_bind_group(ATMOSPHERE_T_LUT_GROUP, atmosphere.bind_group(), &[]);
                }
                _ => rp.set_pipeline(self.r.pipeline(ShaderId::Sky)),
            }
            rp.set_bind_group(SKY_GROUP, sky_bg, &[]);
            rp.draw(0..3, 0..1);
        }

        // Unlayered ground markers: after the opaque meshes and the sky, before the sprites.
        // Telegraphs lie on the ground and read *under* whatever stands on them — a sprite is
        // alpha-blended and writes no depth, so only the draw order keeps a marker from painting over
        // a character's feet.
        let marker_runs = self
            .ground_marker_draw
            .as_ref()
            .map_or(&[][..], |markers| &markers.runs);
        if let Some(run) = marker_runs.first().filter(|run| run.layer.is_none()) {
            self.record_ground_markers(&mut rp, run.range.clone());
        }

        let mut rp = self.record_blended(pass, rp, &main, None);
        // Rain reaches farthest of the transparents, so it draws under the sprites and particles.
        self.record_rain(&mut rp, pass.device, pass.inputs, None);

        // Sprites/billboards, with the layered markers in their places among them.
        let mut sprites_bound = false;
        let bind_sprites = |rp: &mut wgpu::RenderPass<'_>| {
            rp.set_pipeline(self.r.pipeline(ShaderId::Sprite));
            rp.set_bind_group(CAMERA_GROUP, &self.camera_bg, &[]);
            rp.set_bind_group(LIGHTS_GROUP, &self.lights_bg, &[]);
        };
        if marker_runs.iter().all(|run| run.layer.is_none()) {
            bind_sprites(&mut rp);
            sprites_bound = true;
        }
        for step in layer_order(marker_runs, self.sprite_draws.iter().map(|draw| draw.layer)) {
            match step {
                LayerStep::Marker(run) => {
                    self.record_ground_markers(&mut rp, marker_runs[run].range.clone());
                    sprites_bound = false;
                }
                LayerStep::Sprite(batch) => {
                    if !sprites_bound {
                        bind_sprites(&mut rp);
                        sprites_bound = true;
                    }
                    let draw = &self.sprite_draws[batch];
                    rp.set_bind_group(SPRITE_TEX_GROUP, &draw.tex_bg, &[]);
                    rp.set_vertex_buffer(0, draw.instances.slice(draw.range.clone()));
                    rp.draw(0..6, 0..draw.count);
                }
            }
        }

        // Particles: after the sprites, before the text. They are emitted *by* the characters the
        // sprites draw, so they read over them; text is a label and stays legible on top of both.
        // Depth-tested against the opaque meshes and never depth-written, so the whole back-to-front
        // sorted list composites in order, one draw per texture run.
        if let Some(particles) = &self.particle_draw {
            let sun_bg = self.transparent_sun_group(pass.device, pass.inputs);
            let mut bound = ParticleVariant::PLAIN;
            rp.set_pipeline(self.r.particle_pipeline(bound, None));
            rp.set_bind_group(CAMERA_GROUP, &self.camera_bg, &[]);
            rp.set_bind_group(LIGHTS_GROUP, &self.lights_bg, &[]);
            rp.set_bind_group(SUN_GROUP, &sun_bg, &[]);
            rp.set_vertex_buffer(0, particles.instances.slice(..));
            let (world, gun) = particles.runs.split_at(
                particles
                    .runs
                    .partition_point(|run| run.range.end <= particles.viewmodel_start),
            );
            for run in world {
                if run.variant != bound {
                    bound = run.variant;
                    rp.set_pipeline(self.r.particle_pipeline(bound, None));
                }
                rp.set_bind_group(PARTICLE_TEX_GROUP, &run.tex_bg, &[]);
                rp.draw(0..6, run.range.clone());
            }
            // The gun's particles draw last through the lens and depth slice, so a flash is never
            // clipped by a close wall.
            if let (false, Some(lens_bg)) = (gun.is_empty(), &self.viewmodel_camera_bg) {
                rp.set_bind_group(CAMERA_GROUP, lens_bg, &[]);
                for run in gun {
                    if run.variant != bound {
                        bound = run.variant;
                        rp.set_pipeline(self.r.particle_pipeline(bound, None));
                    }
                    rp.set_bind_group(PARTICLE_TEX_GROUP, &run.tex_bg, &[]);
                    rp.draw(0..6, run.range.clone());
                }
            }
        }

        // Weapon trails: after the particles, before the text, under the particles' depth policy.
        if let Some(trails) = &self.trail_draw {
            rp.set_pipeline(self.r.pipeline(ShaderId::Trail));
            rp.set_bind_group(CAMERA_GROUP, &self.camera_bg, &[]);
            rp.set_vertex_buffer(0, trails.verts.slice(..));
            rp.draw(0..trails.count, 0..1);
        }

        // Text.
        for text in &self.text_draws {
            rp.set_pipeline(self.r.pipeline(ShaderId::Text));
            rp.set_bind_group(CAMERA_GROUP, &self.camera_bg, &[]);
            rp.set_bind_group(ATLAS_TEX_GROUP, &text.tex_bg, &[]);
            rp.set_vertex_buffer(0, text.verts.slice(..));
            rp.draw(0..text.count, 0..1);
        }
    }

    /// Draws `range` of the frame's marker instances, binding all a marker draw needs.
    fn record_ground_markers(&self, rp: &mut wgpu::RenderPass<'_>, range: std::ops::Range<u32>) {
        if let Some(markers) = &self.ground_marker_draw {
            rp.set_pipeline(self.r.pipeline(ShaderId::GroundMarker));
            rp.set_bind_group(CAMERA_GROUP, &self.camera_bg, &[]);
            rp.set_bind_group(PROFILES_GROUP, &markers.profiles_bg, &[]);
            rp.set_vertex_buffer(0, markers.instances.slice(..));
            rp.draw(0..6, range);
        }
    }

    /// The transparent layer: the sprites, particles and text of `transparents` redrawn in the same
    /// order with the same depth compare into the layer target, cleared to zero. No sky, no markers:
    /// the opaque depth already places those.
    fn record_transparent_depth(&self, pass: &mut RecordedPass<'_>) {
        let depth_view = pass
            .depth
            .expect("the transparent layer pass declares a depth attachment");
        let target = pass.colors()[0].view;
        // The recorded attachment's format picks the layer twin: B is only there when the graph says so.
        let format = pass.colors()[0].format;

        let main = blended::MainPass {
            label: "transparent_depth",
            target,
            depth: depth_view,
        };
        let breaks = self.blended_draw.as_ref().map_or(0, |d| d.nearest_groups());
        let rp = main.open(
            pass,
            wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
            true,
            breaks == 0,
        );

        let mut rp = self.record_blended(pass, rp, &main, Some(format));
        self.record_rain(&mut rp, pass.device, pass.inputs, Some(format));

        rp.set_pipeline(self.r.transparent_depth_pipeline(ShaderId::Sprite, format));
        rp.set_bind_group(CAMERA_GROUP, &self.camera_bg, &[]);
        rp.set_bind_group(LIGHTS_GROUP, &self.lights_bg, &[]);
        for draw in &self.sprite_draws {
            rp.set_bind_group(SPRITE_TEX_GROUP, &draw.tex_bg, &[]);
            rp.set_vertex_buffer(0, draw.instances.slice(draw.range.clone()));
            rp.draw(0..6, 0..draw.count);
        }

        if let Some(particles) = &self.particle_draw {
            let sun_bg = self.transparent_sun_group(pass.device, pass.inputs);
            let mut bound = ParticleVariant::PLAIN;
            rp.set_pipeline(self.r.particle_pipeline(bound, Some(format)));
            rp.set_bind_group(CAMERA_GROUP, &self.camera_bg, &[]);
            rp.set_bind_group(LIGHTS_GROUP, &self.lights_bg, &[]);
            rp.set_bind_group(SUN_GROUP, &sun_bg, &[]);
            rp.set_vertex_buffer(0, particles.instances.slice(..));
            // The world's own distance only: a gun-layer particle must not stand in for the world
            // behind it.
            for run in particles
                .runs
                .iter()
                .take_while(|run| run.range.end <= particles.viewmodel_start)
            {
                if run.variant != bound {
                    bound = run.variant;
                    rp.set_pipeline(self.r.particle_pipeline(bound, Some(format)));
                }
                rp.set_bind_group(PARTICLE_TEX_GROUP, &run.tex_bg, &[]);
                rp.draw(0..6, run.range.clone());
            }
        }

        if let Some(trails) = &self.trail_draw {
            rp.set_pipeline(self.r.transparent_depth_pipeline(ShaderId::Trail, format));
            rp.set_bind_group(CAMERA_GROUP, &self.camera_bg, &[]);
            rp.set_vertex_buffer(0, trails.verts.slice(..));
            rp.draw(0..trails.count, 0..1);
        }

        for text in &self.text_draws {
            rp.set_pipeline(self.r.transparent_depth_pipeline(ShaderId::Text, format));
            rp.set_bind_group(CAMERA_GROUP, &self.camera_bg, &[]);
            rp.set_bind_group(ATLAS_TEX_GROUP, &text.tex_bg, &[]);
            rp.set_vertex_buffer(0, text.verts.slice(..));
            rp.draw(0..text.count, 0..1);
        }
    }

    /// The overlay pass: blit the composited LDR image (input 0) into the output, then draw the
    /// sorted UI batches on top (`Plan/phase-14-ui.md` decision 4). One render pass, no depth: the
    /// blit's covering triangle writes every pixel opaquely, and each UI batch alpha-blends over it
    /// in the scene's pinned draw order.
    fn record_overlay(&self, pass: &mut RecordedPass<'_>) {
        // All bind groups / uniforms are built before opening the render pass — `begin()` borrows the
        // pass mutably, and the blit's source view lives on the (immutably borrowed) `pass.inputs`.
        let blit_bg = self.r.texture_bind_group(
            pass.device,
            LayoutId::Src,
            pass.inputs[0],
            &self.r.nearest_sampler,
        );

        let ui_bg = self.ui_bind_group(pass);

        // The debug lines' depth read and output extent (`inputs[1]` is `scene_depth`, declared by the
        // graph exactly when lines exist).
        let debug_bg = self.debug_line_draw.as_ref().map(|_| {
            let view_buf = init_buffer(
                pass.device,
                wgpu::BufferUsages::UNIFORM,
                bytemuck::bytes_of(&shader_gen::DebugView {
                    viewport: [
                        pass.colors()[0].extent.width as f32,
                        pass.colors()[0].extent.height as f32,
                    ],
                    pad: [0.0, 0.0],
                }),
            );
            pass.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("debug line bind group"),
                layout: self.r.layouts.get(LayoutId::DebugLine),
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: shader_gen::DEBUG_DEPTH_BINDING,
                        resource: wgpu::BindingResource::TextureView(pass.inputs[1]),
                    },
                    wgpu::BindGroupEntry {
                        binding: shader_gen::DEBUG_VIEW_BINDING,
                        resource: view_buf.as_entire_binding(),
                    },
                ],
            })
        });

        // Load (not clear): the blit covers every pixel, so the output's initial contents don't show.
        let mut rp = pass.begin();

        // Fullscreen blit of the LDR input.
        rp.set_pipeline(self.r.pipeline(ShaderId::Blit));
        rp.set_bind_group(SRC_TEX_GROUP, &blit_bg, &[]);
        rp.draw(0..3, 0..1);

        // Debug lines: over the frame, under the UI.
        if let (Some(lines), Some(debug_bg)) = (&self.debug_line_draw, &debug_bg) {
            rp.set_pipeline(self.r.pipeline(ShaderId::DebugLine));
            rp.set_bind_group(CAMERA_GROUP, &self.camera_bg, &[]);
            rp.set_bind_group(shader_gen::DEBUG_DEPTH_GROUP, debug_bg, &[]);
            rp.set_vertex_buffer(0, lines.verts.slice(..));
            rp.draw(0..lines.count, 0..1);
        }

        // UI batches, in the scene's pinned draw order (segment 0: what draws under the first effect).
        self.draw_ui_batches(&mut rp, &self.ui_batches[0], &ui_bg);
    }

    /// The UI viewport uniform (the target's pixel extent) as a bind group.
    fn ui_bind_group(&self, pass: &RecordedPass<'_>) -> wgpu::BindGroup {
        let ui_uniform = Ui {
            viewport: [
                pass.colors()[0].extent.width as f32,
                pass.colors()[0].extent.height as f32,
            ],
            pad: [0.0, 0.0],
        };
        let ui_buf = init_buffer(
            pass.device,
            wgpu::BufferUsages::UNIFORM,
            bytemuck::bytes_of(&ui_uniform),
        );
        uniform_bind_group(pass.device, self.r.layouts.get(LayoutId::Ui), &ui_buf)
    }

    /// Draws one segment's UI batches in order; the overlay and every screen-effect pass share it.
    fn draw_ui_batches(
        &self,
        rp: &mut wgpu::RenderPass<'_>,
        batches: &[UiBatch],
        ui_bg: &wgpu::BindGroup,
    ) {
        for batch in batches {
            match batch {
                UiBatch::Rects {
                    tex_bg,
                    instances,
                    count,
                } => {
                    rp.set_pipeline(self.r.pipeline(ShaderId::UiRect));
                    rp.set_bind_group(UI_GROUP, ui_bg, &[]);
                    rp.set_bind_group(RECT_TEX_GROUP, tex_bg, &[]);
                    rp.set_vertex_buffer(0, instances.slice(..));
                    rp.draw(0..6, 0..*count);
                }
                UiBatch::Shapes { instances, count } => {
                    rp.set_pipeline(self.r.pipeline(ShaderId::UiShape));
                    rp.set_bind_group(UI_GROUP, ui_bg, &[]);
                    rp.set_vertex_buffer(0, instances.slice(..));
                    rp.draw(0..6, 0..*count);
                }
                UiBatch::Polygons { verts, count } => {
                    rp.set_pipeline(self.r.pipeline(ShaderId::UiPolygon));
                    rp.set_bind_group(UI_GROUP, ui_bg, &[]);
                    rp.set_vertex_buffer(0, verts.slice(..));
                    rp.draw(0..*count, 0..1);
                }
                UiBatch::Text {
                    tex_bg,
                    verts,
                    count,
                    soft,
                } => {
                    rp.set_bind_group(UI_GROUP, ui_bg, &[]);
                    rp.set_bind_group(ATLAS_TEX_GROUP, tex_bg, &[]);
                    rp.set_vertex_buffer(0, verts.slice(..));
                    for (span, is_soft) in text_draw_spans(*count, soft) {
                        if is_soft {
                            rp.set_pipeline(self.r.soft_shadow_pipeline(ShaderId::UiText));
                        } else {
                            rp.set_pipeline(self.r.pipeline(ShaderId::UiText));
                        }
                        rp.draw(span, 0..1);
                    }
                }
            }
        }
    }

    /// Screen-effect pass `k`: blit the layer the overlay (or effect `k - 1`) wrote (input 0), draw
    /// effect `k` over its rect reading that same layer, then UI segment `k + 1` on top. The blit
    /// covers every pixel, so pixels outside the rect match the layer exactly.
    fn record_screen_fx(&self, pass: &mut RecordedPass<'_>, k: usize) {
        let effect = &self.screen_effects[k];
        let target = pass.colors()[0].extent;
        let blit_bg = self.r.texture_bind_group(
            pass.device,
            LayoutId::Src,
            pass.inputs[0],
            &self.r.nearest_sampler,
        );
        let params = effect_params(effect, [target.width as f32, target.height as f32]);
        let params_buf = init_buffer(
            pass.device,
            wgpu::BufferUsages::UNIFORM,
            bytemuck::bytes_of(&params),
        );
        let effect_bg = pass.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("screen effect bind group"),
            layout: self.r.layouts.get(LayoutId::ScreenEffect),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: shader_gen::SCREEN_FX_SRC_BINDING,
                    resource: wgpu::BindingResource::TextureView(pass.inputs[0]),
                },
                wgpu::BindGroupEntry {
                    binding: shader_gen::SCREEN_FX_SAMP_BINDING,
                    resource: wgpu::BindingResource::Sampler(&self.r.linear_sampler),
                },
                wgpu::BindGroupEntry {
                    binding: shader_gen::SCREEN_FX_PARAMS_BINDING,
                    resource: params_buf.as_entire_binding(),
                },
            ],
        });
        let ui_bg = self.ui_bind_group(pass);

        let mut rp = pass.begin();
        rp.set_pipeline(self.r.pipeline(ShaderId::Blit));
        rp.set_bind_group(SRC_TEX_GROUP, &blit_bg, &[]);
        rp.draw(0..3, 0..1);
        rp.set_pipeline(self.r.pipeline(ShaderId::ScreenEffect));
        rp.set_bind_group(0, &effect_bg, &[]);
        rp.draw(0..6, 0..1);
        self.draw_ui_batches(&mut rp, &self.ui_batches[k + 1], &ui_bg);
    }

    /// One fullscreen post effect: clear the target, bind the pass's textures plus `uniform`, and
    /// draw the covering triangle.
    ///
    /// # The binding rule (every fullscreen effect follows it)
    ///
    /// A fullscreen layout is **textures at `0..N`, the sampler at `N`, the uniform at `N + 1`**,
    /// where `N` is the shader's *fixed* texture count — fixed whatever the scene enables, because
    /// one shader gets one bind group layout and one pipeline (the house rule the sunless frame's
    /// 1×1 fallback shadow map established, and the reason `composite` reads `scene_depth`
    /// unconditionally rather than forking).
    ///
    /// Those `N` texture bindings are filled by walking `0..N` once:
    ///
    /// - a binding named by an **absent** [`OptionalInput`] takes that slot's fallback view;
    /// - every other binding takes the next view from `pass.inputs`, in the graph's declared-reads
    ///   order.
    ///
    /// So an optional slot occupies its binding whether or not its feature is on, and the binding
    /// index comes from the generated `shader_gen::*_BINDING` const — reflected out of the WGSL
    /// itself, so a call site cannot name a slot the shader does not have. Adding a *second*
    /// optional input therefore cannot move the first, and turning one off cannot move another;
    /// `binding_plan` is the whole mapping, and `optional_inputs_hold_their_binding` pins exactly
    /// that. The graph's obligation is the mirror image: it declares the inputs a pass actually has
    /// in binding order, which means the optional ones come last, in slot order, behind every
    /// required read.
    ///
    /// `fullscreen_layouts_follow_the_binding_convention` pins the `0..N`, sampler, uniform shape
    /// against the generated consts of every fullscreen layout, so a WGSL edit that renumbers or
    /// reorders a binding fails loudly instead of mis-binding a frame.
    fn fullscreen_effect(
        &self,
        pass: &mut RecordedPass<'_>,
        id: ShaderId,
        optional: &[OptionalInput<'_>],
        uniform: &[u8],
    ) {
        self.fullscreen_effect_with(pass, id, optional, uniform, None);
    }

    /// [`fullscreen_effect`](Self::fullscreen_effect) plus a renderer-owned bind group at index 1.
    fn fullscreen_effect_with(
        &self,
        pass: &mut RecordedPass<'_>,
        id: ShaderId,
        optional: &[OptionalInput<'_>],
        uniform: &[u8],
        extra: Option<&wgpu::BindGroup>,
    ) {
        let device = pass.device;
        let inputs = pass.inputs;
        let uniform_buf = init_buffer(device, wgpu::BufferUsages::UNIFORM, uniform);

        let absent: Vec<u32> = optional
            .iter()
            .filter(|slot| !slot.present)
            .map(|slot| slot.binding)
            .collect();
        let fallback = |binding: u32| {
            optional
                .iter()
                .find(|slot| slot.binding == binding)
                .expect("binding_plan only reports a hole where a slot declared one")
                .fallback
        };
        let mut entries: Vec<wgpu::BindGroupEntry> = binding_plan(inputs.len(), &absent)
            .into_iter()
            .enumerate()
            .map(|(binding, source)| wgpu::BindGroupEntry {
                binding: binding as u32,
                resource: wgpu::BindingResource::TextureView(match source {
                    Some(input) => inputs[input],
                    None => fallback(binding as u32),
                }),
            })
            .collect();
        let sampler_binding = entries.len() as u32;
        entries.push(wgpu::BindGroupEntry {
            binding: sampler_binding,
            resource: wgpu::BindingResource::Sampler(&self.r.linear_sampler),
        });
        entries.push(wgpu::BindGroupEntry {
            binding: sampler_binding + 1,
            resource: uniform_buf.as_entire_binding(),
        });
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("fullscreen effect bind group"),
            layout: self.r.layouts.get(fullscreen_layout(id)),
            entries: &entries,
        });

        let pipelines = &self.r.pipelines[id as usize];
        let target = pass.colors()[0].format;
        let mut rp = pass.begin_clear(wgpu::Color::BLACK);
        rp.set_pipeline(pipelines.for_target(target));
        rp.set_bind_group(0, &bind_group, &[]);
        if let Some(extra) = extra {
            rp.set_bind_group(1, extra, &[]);
        }
        rp.draw(0..3, 0..1);
    }

    /// One pyramid downsample. `karis` inverse-luma-weights the filter's five boxes, which the first
    /// level does and no other (see `bloom_down.wgsl`).
    fn record_bloom_down(&self, pass: &mut RecordedPass<'_>, karis: bool) {
        let [u, v] = target_texel(pass);
        let params = DownsampleParams {
            texel: [u, v, if karis { 1.0 } else { 0.0 }, 0.0],
        };
        self.fullscreen_effect(pass, ShaderId::BloomDown, &[], bytemuck::bytes_of(&params));
    }

    /// One anamorphic streak downsample. `first` is `lens_down_1`, the only level that carries the
    /// streak's own extra threshold on top of the bloom threshold the pyramid already applied.
    fn record_lens_down(&self, pass: &mut RecordedPass<'_>, first: bool) {
        let [u, v] = source_texel(pass.inputs[0]);
        let cut = match self.post.anamorphic_threshold {
            Some(threshold) if first => (threshold - self.post.bloom_threshold).max(0.0),
            _ => 0.0,
        };
        let params = shader_gen::LensDownParams {
            texel: [u, v, cut, 0.0],
        };
        self.fullscreen_effect(pass, ShaderId::LensDown, &[], bytemuck::bytes_of(&params));
    }

    /// One anamorphic streak upsample: the horizontal tent over the coarser level (declared first)
    /// blended into this level's own downsample, by the authored `anamorphic_length`.
    fn record_lens_up(&self, pass: &mut RecordedPass<'_>) {
        let [u, v] = source_texel(pass.inputs[0]);
        let params = shader_gen::LensUpParams {
            texel: [u, v, self.post.anamorphic_length, 0.0],
        };
        self.fullscreen_effect(pass, ShaderId::LensUp, &[], bytemuck::bytes_of(&params));
    }

    /// One Hi-Z pyramid mip: the per-cell minimum depth over the footprint in the source (scene
    /// depth for the seed, the mip above for a reduce).
    fn record_hiz(&self, pass: &mut RecordedPass<'_>) {
        let target = pass.colors()[0].extent;
        let params = shader_gen::HizParams {
            target_extent: [target.width as f32, target.height as f32],
            viewmodel_slice: self.viewmodel_slice,
            pad: 0.0,
        };
        let id = if pass.kind == pass::HIZ_SEED {
            ShaderId::HizSeed
        } else {
            ShaderId::HizReduce
        };
        self.fullscreen_effect(pass, id, &[], bytemuck::bytes_of(&params));
    }

    /// One colour-pyramid mip: the area box over the opaque scene for the seed, the tent over the
    /// mip above for a reduce.
    fn record_ssr_color(&self, pass: &mut RecordedPass<'_>) {
        let target = pass.colors()[0].extent;
        let params = shader_gen::SsrColorParams {
            target_extent: [target.width as f32, target.height as f32],
            reduce: u32::from(pass.kind == pass::SSR_COLOR_REDUCE),
            pad: 0,
        };
        self.fullscreen_effect(pass, ShaderId::SsrColor, &[], bytemuck::bytes_of(&params));
    }

    /// The SSR trace: one mirror ray per trace texel over `hiz`, `ssr_color`, the opaque normal and
    /// depth, in the graph's declared-reads order.
    fn record_ssr_trace(&self, pass: &mut RecordedPass<'_>) {
        let look = crate::ssr_trace::SsrLook::from_post(&self.post);
        let target = pass.colors()[0].extent;
        let levels = crate::ssr_pyramid::levels((target.width, target.height));
        let params = shader_gen::SsrTrace {
            view_proj: self.reflection_space.view_proj.to_cols_array_2d(),
            inv_view_proj: self.reflection_space.inv_view_proj.to_cols_array_2d(),
            cam_pos: self.reflection_space.cam_pos.extend(1.0).to_array(),
            proj_levels: [
                self.proj_y,
                levels as f32,
                // The footprint view reads the pyramid level in place of the radiance.
                f32::from(matches!(
                    self.ssr_view,
                    Some((crate::DebugView::SsrFootprint, _))
                )),
                self.viewmodel_slice,
            ],
            look: [
                look.max_distance,
                look.thickness,
                look.fade[0],
                look.fade[1],
            ],
            view_forward: self.view_forward,
        };
        self.fullscreen_effect(pass, ShaderId::SsrTrace, &[], bytemuck::bytes_of(&params));
    }

    /// A probe face: the lit scene and sky visibility, mirrored for the cube convention.
    fn record_probe_face(&self, pass: &mut RecordedPass<'_>) {
        let params = shader_gen::ProbeFace {
            params: [f32::from(u8::from(self.face_sunlight)), 0.0, 0.0, 0.0],
        };
        self.fullscreen_effect(pass, ShaderId::ProbeFace, &[], bytemuck::bytes_of(&params));
    }

    /// The SSR debug view: the trace's confidence or footprint level as gray, in place of `composite`.
    fn record_ssr_debug(&self, pass: &mut RecordedPass<'_>) {
        let (view, levels) = self
            .ssr_view
            .expect("the graph schedules ssr_debug only for a chain with a view");
        let params = shader_gen::SsrDebug {
            mode: [
                f32::from(view == crate::DebugView::SsrFootprint),
                levels as f32,
                0.0,
                0.0,
            ],
        };
        self.fullscreen_effect(pass, ShaderId::SsrDebug, &[], bytemuck::bytes_of(&params));
    }

    /// The probe index debug view: the winning probe per pixel, in place of `composite`. Binds the
    /// reflections pass's probe list and masks beside its normal and depth reads.
    fn record_probe_debug(&self, pass: &mut RecordedPass<'_>) {
        let mut palette = [[0.0; 4]; 8];
        for (slot, rgb) in palette.iter_mut().zip(crate::PROBE_VIEW_PALETTE) {
            *slot = [rgb[0], rgb[1], rgb[2], 1.0];
        }
        let uniform = shader_gen::ProbeDebug {
            inv_view_proj: self.inv_view_proj.to_cols_array_2d(),
            cam_pos: self.camera_position.extend(1.0).to_array(),
            palette,
        };
        let uniform_buf = init_buffer(
            pass.device,
            wgpu::BufferUsages::UNIFORM,
            bytemuck::bytes_of(&uniform),
        );
        let bind_group = pass.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("probe debug bind group"),
            layout: self.r.layouts.get(LayoutId::ProbeDebug),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: shader_gen::PDBG_NORMAL_BINDING,
                    resource: wgpu::BindingResource::TextureView(pass.inputs[0]),
                },
                wgpu::BindGroupEntry {
                    binding: shader_gen::PDBG_DEPTH_BINDING,
                    resource: wgpu::BindingResource::TextureView(pass.inputs[1]),
                },
                wgpu::BindGroupEntry {
                    binding: shader_gen::PROBE_LIST_BINDING,
                    resource: self.probe_list_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: shader_gen::PROBE_MASK_BINDING,
                    resource: self.probe_mask_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: shader_gen::PDBG_BINDING,
                    resource: uniform_buf.as_entire_binding(),
                },
            ],
        });
        let mut rp = pass.begin();
        rp.set_pipeline(self.r.pipeline(ShaderId::ProbeDebug));
        rp.set_bind_group(0, &bind_group, &[]);
        rp.draw(0..3, 0..1);
    }

    /// The local-shadow atlas debug view: the atlas letterboxed in place of `composite`. The cell table
    /// carries each granted view's near and far planes so the shader can linearise its depth tile.
    fn record_local_shadow_debug(&self, pass: &mut RecordedPass<'_>) {
        let plan = self
            .local_shadow
            .as_ref()
            .expect("the local shadow view is scheduled only with a plan");
        let cells_per_side = crate::local_shadow::ATLAS_CELLS;
        let cell = plan.stats.atlas_edge / cells_per_side;
        let mut cells = [[0.0; 4];
            (crate::local_shadow::ATLAS_CELLS * crate::local_shadow::ATLAS_CELLS) as usize];
        for view in &plan.views {
            let span = view.rect.size / cell;
            for dy in 0..span {
                for dx in 0..span {
                    let (cx, cy) = (view.rect.x / cell + dx, view.rect.y / cell + dy);
                    cells[(cy * cells_per_side + cx) as usize] = [view.near, view.far, 1.0, 0.0];
                }
            }
        }
        let (width, height) = self.size.render;
        let uniform = shader_gen::LocalShadowDebug {
            extent: [
                width as f32,
                height as f32,
                plan.stats.atlas_edge as f32,
                cell as f32,
            ],
            cells,
        };
        let uniform_buf = init_buffer(
            pass.device,
            wgpu::BufferUsages::UNIFORM,
            bytemuck::bytes_of(&uniform),
        );
        let bind_group = pass.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("local shadow debug bind group"),
            layout: self.r.layouts.get(LayoutId::LocalShadowDebug),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: shader_gen::LSDBG_ATLAS_BINDING,
                    resource: wgpu::BindingResource::TextureView(pass.inputs[0]),
                },
                wgpu::BindGroupEntry {
                    binding: shader_gen::LSDBG_BINDING,
                    resource: uniform_buf.as_entire_binding(),
                },
            ],
        });
        let mut rp = pass.begin();
        rp.set_pipeline(self.r.pipeline(ShaderId::LocalShadowDebug));
        rp.set_bind_group(0, &bind_group, &[]);
        rp.draw(0..3, 0..1);
    }

    /// This frame's [`later_pass_owns_film`].
    fn later_pass_owns_film(&self) -> bool {
        later_pass_owns_film(self.has_paint, self.has_smaa, self.resample_owns_output)
    }

    /// The slab march at its own extent: the light the layer scatters and the transmittance,
    /// `(0, 0, 0, 1)` where nothing is marched. The sky draw composites it.
    fn record_cloud_march(&self, pass: &mut RecordedPass<'_>) {
        let clear = wgpu::Color {
            r: 0.0,
            g: 0.0,
            b: 0.0,
            a: 1.0,
        };
        let (Some(sky_bg), Some(atmosphere), Some(march)) = (
            &self.sky_bg,
            self.r.atmosphere_binding(self.atmosphere_sky),
            self.r.cloud_march.get(),
        ) else {
            drop(pass.begin_clear(clear));
            return;
        };
        let target = pass.colors()[0].extent;
        let tier = shader_gen::CloudTier {
            extent: [
                target.width as f32,
                target.height as f32,
                f32::from(u8::from(self.r.cloud_skip)),
                0.0,
            ],
        };
        let tier_buf = init_buffer(
            pass.device,
            wgpu::BufferUsages::UNIFORM,
            bytemuck::bytes_of(&tier),
        );
        let depth_bg = pass.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("cloud march depth"),
            layout: self.r.layouts.get(LayoutId::CloudDepth),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: shader_gen::CLOUD_DEPTH_BINDING,
                    resource: wgpu::BindingResource::TextureView(pass.inputs[0]),
                },
                wgpu::BindGroupEntry {
                    binding: shader_gen::CLOUD_TIER_BINDING,
                    resource: tier_buf.as_entire_binding(),
                },
            ],
        });
        let format = pass.colors()[0].format;
        let mut rp = pass.begin_clear(clear);
        rp.set_pipeline(self.r.pipelines[ShaderId::SkyCloudMarch as usize].for_target(format));
        rp.set_bind_group(SKY_GROUP, sky_bg, &[]);
        rp.set_bind_group(ATMOSPHERE_T_LUT_GROUP, atmosphere.bind_group(), &[]);
        let slab = march.bind_group(
            &self.r.gpu,
            self.r.layouts.get(LayoutId::CloudSlab),
            atmosphere.ambient(),
            self.atmosphere_sky,
        );
        rp.set_bind_group(SLAB_GROUP, slab, &[]);
        rp.set_bind_group(shader_gen::CLOUD_DEPTH_GROUP, &depth_bg, &[]);
        rp.draw(0..3, 0..1);
    }

    /// The group the sky draw reads the cloud march through: the march (the graph schedules it
    /// before the rain map) and its sampler.
    fn cloud_layer_group(&self, pass: &RecordedPass<'_>) -> wgpu::BindGroup {
        // `wet`, not `rain_draw`: the graph reads the map for a rain that draws nothing too.
        let rain = usize::from(self.wet.is_some());
        let view = pass.inputs[pass.inputs.len() - 1 - rain];
        pass.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("cloud layer"),
            layout: self.r.layouts.get(LayoutId::CloudLayer),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: shader_gen::CLOUD_LAYER_BINDING,
                    resource: wgpu::BindingResource::TextureView(view),
                },
                wgpu::BindGroupEntry {
                    binding: shader_gen::CLOUD_LAYER_SAMP_BINDING,
                    resource: wgpu::BindingResource::Sampler(&self.r.linear_sampler),
                },
            ],
        })
    }

    fn record_paint_tensor(&self, pass: &mut RecordedPass<'_>) {
        let params = shader_gen::PaintTensorParams {
            rt_metrics: rt_metrics(pass),
        };
        self.fullscreen_effect(
            pass,
            ShaderId::PaintTensor,
            &[],
            bytemuck::bytes_of(&params),
        );
    }

    /// `(grain, dither, film_pass)` for the painterly pass that writes the seam: it applies the grain
    /// and dither the composite skipped, unless SMAA or a resample behind it owns them.
    fn paint_film(&self) -> (f32, u32, u32) {
        let later = self.has_smaa || self.resample_owns_output;
        (
            if later { 0.0 } else { self.post.grain },
            u32::from(self.post.dither && !later),
            u32::from(later),
        )
    }

    fn record_paint_down(&self, pass: &mut RecordedPass<'_>) {
        let params = shader_gen::PaintDownParams {
            rt_metrics: rt_metrics(pass),
        };
        self.fullscreen_effect(pass, ShaderId::PaintDown, &[], bytemuck::bytes_of(&params));
    }

    /// The painterly filter. The radius follows the target's height, so the stroke covers the same
    /// share of the frame at every render scale and paint scale.
    fn record_paint_filter(&self, pass: &mut RecordedPass<'_>) {
        let (grain, dither, film_pass) = if self.paint_reduced {
            (0.0, 0, 0)
        } else {
            self.paint_film()
        };
        let height = pass.colors()[0].extent.height as f32;
        let params = shader_gen::PaintFilterParams {
            inv_view_proj: self.inv_view_proj.to_cols_array_2d(),
            cam_pos: self.camera_position.to_array(),
            radius_px: (self.post.paint_size * height).max(1.0),
            view_forward: self.view_forward,
            viewmodel_slice: self.viewmodel_slice,
            strength: self.post.paint,
            near: self.post.paint_near,
            grain,
            grain_size: self.post.grain_size,
            dither,
            grain_animated: u32::from(self.post.grain_tick.is_some()),
            grain_tick: self.post.grain_tick.unwrap_or(0),
            film_pass,
            blend: u32::from(!self.paint_reduced),
            pad0: 0,
            pad1: 0,
        };
        self.fullscreen_effect(
            pass,
            ShaderId::PaintFilter,
            &[],
            bytemuck::bytes_of(&params),
        );
    }

    fn record_paint_blend(&self, pass: &mut RecordedPass<'_>) {
        let (grain, dither, film_pass) = self.paint_film();
        let params = shader_gen::PaintBlendParams {
            inv_view_proj: self.inv_view_proj.to_cols_array_2d(),
            cam_pos: self.camera_position.to_array(),
            viewmodel_slice: self.viewmodel_slice,
            view_forward: self.view_forward,
            strength: self.post.paint,
            near: self.post.paint_near,
            grain,
            grain_size: self.post.grain_size,
            dither,
            grain_animated: u32::from(self.post.grain_tick.is_some()),
            grain_tick: self.post.grain_tick.unwrap_or(0),
            film_pass,
        };
        self.fullscreen_effect(pass, ShaderId::PaintBlend, &[], bytemuck::bytes_of(&params));
    }

    /// The supersampling resolve: the composited render-extent image box-filtered down to the output
    /// extent. The source extent comes from the frame's [`FrameSize`] rather than the pass (a
    /// `RecordedPass` knows only what it writes), and the ratio is computed here so the shader loops
    /// over texels rather than re-deriving it per pixel.
    fn record_smaa_edges(&self, pass: &mut RecordedPass<'_>) {
        let params = shader_gen::SmaaEdgesParams {
            rt_metrics: rt_metrics(pass),
        };
        self.fullscreen_effect(pass, ShaderId::SmaaEdges, &[], bytemuck::bytes_of(&params));
    }

    /// The SMAA weights: the edges, with the area and search tables bound at their fixed slots.
    fn record_smaa_weights(&self, pass: &mut RecordedPass<'_>) {
        let luts = self
            .r
            .smaa_luts
            .as_ref()
            .expect("set_anti_aliasing(Smaa) uploads the SMAA tables");
        let params = shader_gen::SmaaWeightsParams {
            rt_metrics: rt_metrics(pass),
        };
        let tables = [
            OptionalInput::fixed(shader_gen::SMAA_AREA_TEX_BINDING, &luts.area.view),
            OptionalInput::fixed(shader_gen::SMAA_SEARCH_TEX_BINDING, &luts.search.view),
        ];
        self.fullscreen_effect(
            pass,
            ShaderId::SmaaWeights,
            &tables,
            bytemuck::bytes_of(&params),
        );
    }

    /// The SMAA blend, which also applies the grain and dither the composite skipped, unless the
    /// resample after it owns them.
    fn record_smaa_blend(&self, pass: &mut RecordedPass<'_>) {
        let (width, height) = self.size.render;
        let params = shader_gen::SmaaBlendParams {
            rt_metrics: [
                1.0 / width as f32,
                1.0 / height as f32,
                width as f32,
                height as f32,
            ],
            grain: if self.resample_owns_output {
                0.0
            } else {
                self.post.grain
            },
            grain_size: self.post.grain_size,
            dither: u32::from(self.post.dither && !self.resample_owns_output),
            grain_animated: u32::from(self.post.grain_tick.is_some()),
            grain_tick: self.post.grain_tick.unwrap_or(0),
            film_pass: u32::from(self.resample_owns_output),
            pad1: 0,
            pad2: 0,
        };
        self.fullscreen_effect(pass, ShaderId::SmaaBlend, &[], bytemuck::bytes_of(&params));
    }

    fn record_resolve(&self, pass: &mut RecordedPass<'_>) {
        let (source_w, source_h) = self.size.render;
        let target = pass.colors()[0].extent;
        let owns = self.resample_owns_output;
        let params = ResolveParams {
            source_extent: [source_w as f32, source_h as f32],
            ratio: [
                source_w as f32 / target.width.max(1) as f32,
                source_h as f32 / target.height.max(1) as f32,
            ],
            grain: if owns { self.post.grain } else { 0.0 },
            grain_size: self.post.grain_size,
            dither: u32::from(owns && self.post.dither),
            output_height: target.height as f32,
            grain_animated: u32::from(self.post.grain_tick.is_some()),
            grain_tick: self.post.grain_tick.unwrap_or(0),
            pad0: 0,
            pad1: 0,
        };
        self.fullscreen_effect(pass, ShaderId::Resolve, &[], bytemuck::bytes_of(&params));
    }

    /// The sub-native magnification: the composited render-extent image bilinearly filtered up to the
    /// output extent. Same source of truth as [`record_resolve`](FrameRecorder::record_resolve) — the
    /// frame's [`FrameSize`], since a `RecordedPass` knows only what it writes — and the same ratio,
    /// here below 1.
    fn record_upscale(&self, pass: &mut RecordedPass<'_>) {
        let (source_w, source_h) = self.size.render;
        let target = pass.colors()[0].extent;
        let owns = self.resample_owns_output;
        let params = UpscaleParams {
            source_extent: [source_w as f32, source_h as f32],
            ratio: [
                source_w as f32 / target.width.max(1) as f32,
                source_h as f32 / target.height.max(1) as f32,
            ],
            grain: if owns { self.post.grain } else { 0.0 },
            grain_size: self.post.grain_size,
            dither: u32::from(owns && self.post.dither),
            output_height: target.height as f32,
            grain_animated: u32::from(self.post.grain_tick.is_some()),
            grain_tick: self.post.grain_tick.unwrap_or(0),
            pad0: 0,
            pad1: 0,
        };
        self.fullscreen_effect(pass, ShaderId::Upscale, &[], bytemuck::bytes_of(&params));
    }

    /// One pyramid upsample: the tent filter over the coarser accumulation plus this level's own
    /// downsample result. Which two textures those are is the pass's declared read order.
    fn record_bloom_up(&self, pass: &mut RecordedPass<'_>) {
        let [u, v] = target_texel(pass);
        let params = UpsampleParams {
            texel: [u, v, 0.0, 0.0],
        };
        self.fullscreen_effect(pass, ShaderId::BloomUp, &[], bytemuck::bytes_of(&params));
    }
}

/// A texture binding a fullscreen effect keeps whether or not the feature that fills it is enabled.
///
/// The graph declares a conditional pass's target only when that pass exists, so an effect consuming
/// one has an input that is sometimes there and sometimes not. Rather than fork the shader into two
/// layouts and two pipelines, the consumer names the slot's **fixed** binding and hands over a 1×1
/// stand-in for the frames where the producer did not run — see
/// [`FrameRecorder::fullscreen_effect`] for the full rule.
struct OptionalInput<'a> {
    /// The slot's binding index, taken from the generated `shader_gen::*_BINDING` const so it is the
    /// WGSL's own number rather than a copy of it.
    binding: u32,
    /// Whether the graph declared this input for this pass — the same condition that put the
    /// producing pass in the graph.
    present: bool,
    /// The view bound when it did not: a persistent 1×1 texture of the right class, never sampled
    /// (the shader's uniform flag takes the branch).
    fallback: &'a wgpu::TextureView,
}

impl<'a> OptionalInput<'a> {
    /// A renderer-owned texture at a fixed binding, never a graph input: the slot is always
    /// "absent" from the graph, so `fullscreen_effect` binds `view` there.
    fn fixed(binding: u32, view: &'a wgpu::TextureView) -> Self {
        Self {
            binding,
            present: false,
            fallback: view,
        }
    }
}

/// The composite's exposure multiplier with the EV `compensation` and the player's `brightness`
/// applied. With both zero it returns `exposure` untouched, so an uncompensated frame never
/// computes `exposure * 2^0`; with no brightness the arithmetic is the compensation's alone.
fn compensated(exposure: f32, compensation: f32, brightness: f32) -> f32 {
    if brightness != 0.0 {
        exposure * (compensation + brightness).exp2()
    } else if compensation == 0.0 {
        exposure
    } else {
        exposure * compensation.exp2()
    }
}

/// `(1 / width, 1 / height, width, height)` of the pass's first colour target, the SMAA shaders'
/// `rt_metrics`.
fn rt_metrics(pass: &RecordedPass<'_>) -> [f32; 4] {
    let extent = pass.colors()[0].extent;
    let (width, height) = (extent.width as f32, extent.height as f32);
    [1.0 / width, 1.0 / height, width, height]
}

/// Which graph input fills each texture binding of a fullscreen effect, or `None` where an absent
/// optional slot's fallback goes: entry `b` is binding `b`, and the total length is the shader's
/// fixed texture count (`input_count` plus the slots that went missing).
///
/// Split out of [`FrameRecorder::fullscreen_effect`] because it is the whole of the optional-input
/// rule and it is pure arithmetic — no GPU, so `optional_inputs_hold_their_binding` can pin it
/// directly. `absent` holds the bindings of the optional slots the graph did not supply, in any
/// order; every other binding consumes the next input, so the present ones must have been declared
/// in binding order (the graph half of the rule).
fn binding_plan(input_count: usize, absent: &[u32]) -> Vec<Option<usize>> {
    let mut next = 0usize;
    (0..input_count + absent.len())
        .map(|binding| {
            if absent.contains(&(binding as u32)) {
                return None;
            }
            let input = next;
            next += 1;
            Some(input)
        })
        .collect()
}

/// One texel of a sampled input, in UV.
fn source_texel(view: &wgpu::TextureView) -> [f32; 2] {
    let texture = view.texture();
    [
        1.0 / texture.width().max(1) as f32,
        1.0 / texture.height().max(1) as f32,
    ]
}

/// A tint divided by its Rec.709 luma, so the light it adds equals the unit strength it multiplies;
/// a zero-luma tint (which validation rejects) adds nothing.
fn luma_normalized(tint: [f32; 3]) -> [f32; 3] {
    let luma = tint[0] * 0.2126 + tint[1] * 0.7152 + tint[2] * 0.0722;
    if luma > 0.0 {
        tint.map(|channel| channel / luma)
    } else {
        [0.0; 3]
    }
}

/// One texel of the pass's target, in UV. Every post parameter is expressed in these screen-relative
/// units rather than source texels, so a filter's footprint is a fixed fraction of the frame.
fn target_texel(pass: &RecordedPass<'_>) -> [f32; 2] {
    let extent = pass.colors()[0].extent;
    [
        1.0 / extent.width.max(1) as f32,
        1.0 / extent.height.max(1) as f32,
    ]
}

/// Whether a pass behind `composite` owns the grain and dither: the painterly filter, SMAA or a
/// resample.
fn later_pass_owns_film(has_paint: bool, has_smaa: bool, resample_owns_output: bool) -> bool {
    has_paint || has_smaa || resample_owns_output
}

/// The bind group layout a fullscreen effect binds at group 0 — its registry row's first entry; a
/// second one is the caller's own (`fullscreen_effect_with`). Only a fullscreen post shader reaches here.
fn fullscreen_layout(id: ShaderId) -> LayoutId {
    match id.desc().layouts {
        [Some(layout), ..] => *layout,
        _ => panic!("{} is not a fullscreen effect", id.file_name()),
    }
}

/// The `Composite.tonemap` selector for an operator — the WGSL `TONEMAP_*` consts the shader-bindgen
/// hoisted out of `composite.wgsl`, so the two sides of this mapping cannot drift: renaming or
/// renumbering a selector in the shader breaks this match at compile time instead of silently
/// selecting the wrong curve.
fn tonemap_selector(operator: TonemapOperator) -> u32 {
    match operator {
        TonemapOperator::Agx => shader_gen::TONEMAP_AGX,
        TonemapOperator::Aces => shader_gen::TONEMAP_ACES,
        TonemapOperator::Neutral => shader_gen::TONEMAP_NEUTRAL,
        TonemapOperator::None => shader_gen::TONEMAP_NONE,
    }
}

// --- GPU resource construction helpers -----------------------------------------------------------

/// Marks an instance of a listed redraw's draw that claims nothing.
const RECV_NONE: u32 = u32::MAX;

/// The instance values of a listed redraw: for each draw holding a mesh of `listed` (ascending),
/// every one of its instances' entry in `values` (parallel to `listed`), `RECV_NONE` for an unlisted
/// one, so a draw of the cull's compacted slice (which keeps every instance) claims nothing for it.
/// Beside them, each draw's offset into those values, `None` for a draw holding no listed mesh.
fn listed_ids<'a>(
    draws: impl Iterator<Item = &'a [u32]>,
    listed: &[u32],
    values: &[u32],
) -> (Vec<u32>, Vec<Option<u32>>) {
    let mut ids: Vec<u32> = Vec::new();
    let bases = draws
        .map(|sources| {
            if listed.is_empty() || only_ranges(sources, listed).is_empty() {
                return None;
            }
            let base = ids.len() as u32;
            ids.extend(
                sources
                    .iter()
                    .map(|id| listed.binary_search(id).map_or(RECV_NONE, |at| values[at])),
            );
            Some(base)
        })
        .collect();
    debug_assert!(
        ids.iter()
            .all(|&id| id < TERRAIN_RECEIVER || id == RECV_NONE),
        "a listed value is below TERRAIN_RECEIVER, exact through the +0.5 round",
    );
    (ids, bases)
}

/// The bytes of a storage-buffer array, or one zeroed element when it is empty: a zero-sized buffer
/// cannot be bound, and a shader that never indexes the array never reads the stand-in.
fn storage_bytes<T: Pod>(items: &[T]) -> Vec<u8> {
    if items.is_empty() {
        vec![0; std::mem::size_of::<T>()]
    } else {
        bytemuck::cast_slice(items).to_vec()
    }
}

/// Creates a buffer initialized with `data` via `mapped_at_creation` (no queue needed).
fn init_buffer(device: &wgpu::Device, usage: wgpu::BufferUsages, data: &[u8]) -> wgpu::Buffer {
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("ludion frame buffer"),
        size: data.len() as u64,
        usage,
        mapped_at_creation: true,
    });
    {
        let mut mapped = buffer
            .slice(..)
            .get_mapped_range_mut()
            .expect("a freshly mapped_at_creation buffer is always mappable");
        mapped.copy_from_slice(data);
    }
    buffer.unmap();
    buffer
}

/// Uploads RGBA8 pixels to a sampleable sRGB texture with one mip level — every texture the sprite,
/// text and UI paths sample.
fn upload_texture(gpu: &Gpu, width: u32, height: u32, rgba: &[u8]) -> GpuTexture {
    upload_texture_in(
        gpu,
        width,
        height,
        rgba,
        wgpu::TextureFormat::Rgba8UnormSrgb,
        1,
    )
}

/// Uploads RGBA8 pixels to level 0 of a sampleable `format` texture with `mip_levels` levels. Levels
/// past 0 are allocated and left undefined — filling them is [`MipGen`]'s job, which is why a
/// multi-level texture also asks for `RENDER_ATTACHMENT`.
fn upload_texture_in(
    gpu: &Gpu,
    width: u32,
    height: u32,
    rgba: &[u8],
    format: wgpu::TextureFormat,
    mip_levels: u32,
) -> GpuTexture {
    let device = gpu.device();
    let mut usage = wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST;
    if mip_levels > 1 {
        usage |= wgpu::TextureUsages::RENDER_ATTACHMENT;
    }
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("ludion texture"),
        size: wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: mip_levels,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage,
        view_formats: &[],
    });
    gpu.queue().write_texture(
        wgpu::TexelCopyTextureInfo {
            texture: &texture,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        rgba,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(width * 4),
            rows_per_image: Some(height),
        },
        wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
    );
    let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
    GpuTexture { texture, view }
}

/// Uploads a whole CPU mip chain (`levels[0]` is the base) to a sampleable `format` texture.
fn upload_texture_levels_in(
    gpu: &Gpu,
    levels: &[ludion_assets::mips::Level],
    format: wgpu::TextureFormat,
) -> GpuTexture {
    let base = &levels[0];
    let texture = gpu.device().create_texture(&wgpu::TextureDescriptor {
        label: Some("ludion texture"),
        size: wgpu::Extent3d {
            width: base.width as u32,
            height: base.height as u32,
            depth_or_array_layers: 1,
        },
        mip_level_count: levels.len() as u32,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    for (mip_level, level) in levels.iter().enumerate() {
        gpu.queue().write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &texture,
                mip_level: mip_level as u32,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            &level.rgba,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(level.width as u32 * 4),
                rows_per_image: Some(level.height as u32),
            },
            wgpu::Extent3d {
                width: level.width as u32,
                height: level.height as u32,
                depth_or_array_layers: 1,
            },
        );
    }
    let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
    GpuTexture { texture, view }
}

/// The cache key of one scene map: a source map keys on its content hash (and, for a mask
/// base-colour map, its cutoff, since the mips depend on it), a cooked map on its cook key and its
/// block format.
fn mesh_texture_key(map: &MeshTexture, srgb: bool, cutoff: Option<f32>) -> MeshTextureKey {
    match &map.image {
        MapImage::Source(image) => MeshTextureKey {
            hash: image.hash,
            srgb,
            encoding: MapEncoding::Rgba8,
            alpha_cutoff: cutoff.map(f32::to_bits),
        },
        MapImage::Cooked(cooked) => MeshTextureKey {
            hash: cooked.key,
            srgb,
            encoding: cooked.image.format.into(),
            alpha_cutoff: None,
        },
    }
}

/// Uploads a cooked map with every stored mip level (no mipgen) into a texture a material slot can
/// bind, in the sRGB or linear variant the slot samples.
///
/// The device's support is checked first: handing wgpu a format the device never requested would be an
/// uncaptured `L2010`, not a fallback. Each level is copied at its *physical* size — whole 4×4 blocks —
/// so the 2×2 and 1×1 tail levels copy a full block.
fn upload_compressed_in(
    gpu: &Gpu,
    image: &CompressedImage,
    slot_srgb: bool,
) -> Result<GpuTexture, CompressedUploadError> {
    if !gpu.supports_compressed(image.format) {
        return Err(CompressedUploadError::Unsupported {
            format: image.format,
        });
    }
    compressed::validate(image, slot_srgb)?;
    let texture = gpu.device().create_texture(&wgpu::TextureDescriptor {
        label: Some("ludion cooked texture"),
        size: wgpu::Extent3d {
            width: image.width,
            height: image.height,
            depth_or_array_layers: 1,
        },
        mip_level_count: image.level_count(),
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: compressed::wgpu_format(image.format, image.srgb),
        // The readback test copies levels back out.
        usage: wgpu::TextureUsages::TEXTURE_BINDING
            | wgpu::TextureUsages::COPY_DST
            | if cfg!(test) {
                wgpu::TextureUsages::COPY_SRC
            } else {
                wgpu::TextureUsages::empty()
            },
        view_formats: &[],
    });
    copy_levels_staged(gpu, &texture, image, 0);
    let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
    Ok(GpuTexture { texture, view })
}

/// Copies every level of `image` into slice `layer` of `texture` through one staging buffer and one submit. A
/// `Queue::write_texture` per level allocates its own staging buffer, which thousands of small mips
/// per scene turn into the dominant upload cost.
pub(crate) fn copy_levels_staged(
    gpu: &Gpu,
    texture: &wgpu::Texture,
    image: &CompressedImage,
    layer: u32,
) {
    /// The D3D12 buffer-to-texture placement alignment; harmless on the other backends.
    const PLACEMENT_ALIGNMENT: u64 = 512;
    let align_up = |value: u64, to: u64| value.div_ceil(to) * to;

    let mut layouts = Vec::with_capacity(image.levels.len());
    let mut size = 0u64;
    for level in 0..image.level_count() {
        let (bw, bh) = image.blocks(level);
        let row = align_up(
            u64::from(bw * compressed::BLOCK_BYTES),
            u64::from(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT),
        );
        let offset = align_up(size, PLACEMENT_ALIGNMENT);
        layouts.push((offset, row as u32));
        size = offset + row * u64::from(bh);
    }

    let staging = gpu.device().create_buffer(&wgpu::BufferDescriptor {
        label: Some("ludion cooked staging"),
        size: align_up(size, wgpu::COPY_BUFFER_ALIGNMENT),
        usage: wgpu::BufferUsages::COPY_SRC,
        mapped_at_creation: true,
    });
    {
        let mut mapped = staging
            .slice(..)
            .get_mapped_range_mut()
            .expect("mapped range");
        for ((level, bytes), &(offset, row)) in (0..).zip(&image.levels).zip(&layouts) {
            let (bw, _) = image.blocks(level);
            let packed = (bw * compressed::BLOCK_BYTES) as usize;
            for (y, src) in bytes.chunks_exact(packed).enumerate() {
                let at = offset as usize + y * row as usize;
                mapped.slice(at..at + packed).copy_from_slice(src);
            }
        }
    }
    staging.unmap();

    let mut encoder = gpu
        .device()
        .create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("ludion cooked upload"),
        });
    for ((level, _), &(offset, row)) in (0..).zip(&image.levels).zip(&layouts) {
        let (bw, bh) = image.blocks(level);
        encoder.copy_buffer_to_texture(
            wgpu::TexelCopyBufferInfo {
                buffer: &staging,
                layout: wgpu::TexelCopyBufferLayout {
                    offset,
                    bytes_per_row: Some(row),
                    rows_per_image: Some(bh),
                },
            },
            wgpu::TexelCopyTextureInfo {
                texture,
                mip_level: level,
                origin: wgpu::Origin3d {
                    x: 0,
                    y: 0,
                    z: layer,
                },
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::Extent3d {
                width: bw * 4,
                height: bh * 4,
                depth_or_array_layers: 1,
            },
        );
    }
    gpu.submit(encoder.finish());
}

/// How many taps a material sampler filters an oblique surface with. 16 is the ceiling wgpu exposes and
/// what a floor or wall seen at a grazing angle needs; both pinned GPUs honour it, and a driver that
/// filters differently is a golden re-bless, not a correctness break (`Plan/textured-pbr.md` G6).
const MATERIAL_ANISOTROPY: u16 = 16;

/// The group-4 uniform of a draw that carries no map: no flag bits, so the shader takes the untextured
/// arithmetic and the two scalars are never read. They are still written `1.0` — the glTF defaults — so
/// the bytes say what they would mean.
const UNTEXTURED_MATERIAL: MeshMaterial = MeshMaterial {
    flags: 0,
    normal_scale: 1.0,
    occlusion_strength: 1.0,
    alpha_cutoff: 0.0,
};

/// The texture binding index per material slot, in the order [`material_maps`] and
/// [`default_material_views`] list them.
const MATERIAL_TEX_BINDINGS: [u32; 5] = [
    shader_gen::BASE_COLOR_TEX_BINDING,
    shader_gen::METALLIC_ROUGHNESS_TEX_BINDING,
    shader_gen::NORMAL_TEX_BINDING,
    shader_gen::OCCLUSION_TEX_BINDING,
    shader_gen::EMISSIVE_TEX_BINDING,
];

/// The `flags` bit per material slot, in binding order — the CPU half of the shader's `MATERIAL_*`
/// consts, which are themselves hoisted out of `mesh.wgsl`.
const MATERIAL_FLAGS: [u32; 5] = [
    MATERIAL_BASE_COLOR,
    MATERIAL_METALLIC_ROUGHNESS,
    MATERIAL_NORMAL,
    MATERIAL_OCCLUSION,
    MATERIAL_EMISSIVE,
];

/// One material sampler: trilinear and anisotropic, with `mode` on both axes. `mipmap_filter: Linear`
/// is the point — it is what makes the generated chain a smooth transition instead of a visible seam
/// where the level changes.
fn material_sampler(device: &wgpu::Device, mode: wgpu::AddressMode) -> wgpu::Sampler {
    device.create_sampler(&wgpu::SamplerDescriptor {
        label: Some("ludion material sampler"),
        address_mode_u: mode,
        address_mode_v: mode,
        address_mode_w: mode,
        mag_filter: wgpu::FilterMode::Linear,
        min_filter: wgpu::FilterMode::Linear,
        mipmap_filter: wgpu::MipmapFilterMode::Linear,
        anisotropy_clamp: MATERIAL_ANISOTROPY,
        ..Default::default()
    })
}

/// One map slot: the map, whether its source is sRGB-encoded, and the mask cutoff its mips preserve
/// coverage for (`Some` only on a mask material's base colour).
type MapSlot<'a> = (Option<&'a MeshTexture>, bool, Option<f32>);

/// A material's five slots in binding order, each paired with whether its source is sRGB-encoded — the
/// colour-space half of the texture cache key. Base colour and emissive carry authored colour and
/// decode; metallic-roughness, normal and occlusion carry measurements and are already linear
/// (`Plan/textured-pbr.md` decision 5).
fn material_maps(textures: &MeshTextures) -> [MapSlot<'_>; 5] {
    [
        (textures.base_color.as_ref(), true, textures.alpha_cutoff),
        (textures.metallic_roughness.as_ref(), false, None),
        (textures.normal.as_ref(), false, None),
        (textures.occlusion.as_ref(), false, None),
        (textures.emissive.as_ref(), true, None),
    ]
}

/// A decal's three maps, each paired with whether its source is sRGB-encoded: the base colour decodes,
/// the normal and metallic-roughness maps are measurements ([`material_maps`]'s rule).
fn decal_maps(maps: &DecalMaps) -> [MapSlot<'_>; 3] {
    [
        (maps.base_color.as_ref(), true, None),
        (maps.normal.as_ref(), false, None),
        (maps.metallic_roughness.as_ref(), false, None),
    ]
}

/// The 1×1 default view per material slot, in binding order: white base colour, white
/// metallic-roughness and occlusion, a flat normal, black emissive.
fn default_material_views<'a>(
    white: &'a GpuTexture,
    defaults: &'a MaterialDefaults,
) -> [&'a wgpu::TextureView; 5] {
    [
        &white.view,
        &defaults.white_linear.view,
        &defaults.flat_normal.view,
        &defaults.white_linear.view,
        &defaults.black_srgb.view,
    ]
}

/// Binds the mesh pass's group 4: the five map views in binding order, the sampler they share, and the
/// `flags`/scalar uniform (its own tiny buffer, written once — the group outlives the frame that built
/// it, so there is nothing per-frame to update).
fn material_bind_group(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    views: [&wgpu::TextureView; 5],
    sampler: &wgpu::Sampler,
    params: MeshMaterial,
) -> wgpu::BindGroup {
    let params_buf = init_buffer(
        device,
        wgpu::BufferUsages::UNIFORM,
        bytemuck::bytes_of(&params),
    );
    let mut entries: Vec<wgpu::BindGroupEntry<'_>> = views
        .iter()
        .zip(MATERIAL_TEX_BINDINGS)
        .map(|(view, binding)| wgpu::BindGroupEntry {
            binding,
            resource: wgpu::BindingResource::TextureView(view),
        })
        .collect();
    entries.push(wgpu::BindGroupEntry {
        binding: shader_gen::MATERIAL_SAMP_BINDING,
        resource: wgpu::BindingResource::Sampler(sampler),
    });
    entries.push(wgpu::BindGroupEntry {
        binding: shader_gen::MATERIAL_BINDING,
        resource: params_buf.as_entire_binding(),
    });
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("mesh material bind group"),
        layout,
        entries: &entries,
    })
}

/// Which of a mesh-geometry shader's four pipelines a draw records with.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
struct MeshVariant {
    /// The model matrix is a reflection: winding reversed so the outside faces stay the front.
    mirrored: bool,
    /// The mesh draws both faces; the shader shades a back face with the flipped normal.
    double_sided: bool,
}

impl MeshVariant {
    const PLAIN: MeshVariant = MeshVariant {
        mirrored: false,
        double_sided: false,
    };
    /// Every variant, in [`index`](MeshVariant::index) order.
    const ALL: [MeshVariant; 4] = [
        MeshVariant::PLAIN,
        MeshVariant {
            mirrored: true,
            double_sided: false,
        },
        MeshVariant {
            mirrored: false,
            double_sided: true,
        },
        MeshVariant {
            mirrored: true,
            double_sided: true,
        },
    ];

    fn index(self) -> usize {
        usize::from(self.mirrored) | usize::from(self.double_sided) << 1
    }
}

/// The shader a caster pipeline runs: with [`MeshVariant::index`] it names the pipeline slot.
fn caster_shader(key: CasterPipeline) -> ShaderId {
    if key.cutout {
        ShaderId::ShadowCutout
    } else {
        ShaderId::Shadow
    }
}

/// The primitive state of a mesh-geometry pipeline. `Cw` for a mirrored model (a negative
/// determinant reverses triangle winding, so its outside faces would otherwise be the culled ones,
/// and `front_facing` stays right for a double-sided draw); no culling when double-sided.
fn mesh_primitive(variant: MeshVariant) -> wgpu::PrimitiveState {
    wgpu::PrimitiveState {
        cull_mode: (!variant.double_sided).then_some(wgpu::Face::Back),
        front_face: if variant.mirrored {
            wgpu::FrontFace::Cw
        } else {
            wgpu::FrontFace::Ccw
        },
        ..Default::default()
    }
}

/// The bytes an asset mesh uploads, and the counts it draws.
struct MeshPayload<'a> {
    vertices: Vec<MeshVertex>,
    indices: Cow<'a, [u32]>,
    vertex_count: u32,
    index_count: u32,
    /// The counts of a mesh over the buffer limit, which uploads one unused vertex and index.
    refused: Option<(u64, u64)>,
}

/// An interleaved [`MeshVertex`] per vertex (position + faceted normal + per-vertex color +
/// per-vertex material + UV + tangent, zipped from the flat lists) and the `u32` indices. The size
/// test comes before anything is read or built.
fn mesh_payload(mesh: &MeshData) -> MeshPayload<'_> {
    let vertex_count = mesh.positions.len() / 3;
    let counts = (vertex_count as u64, mesh.indices.len() as u64);
    if refused_mesh::exceeds(counts.0, counts.1) {
        return MeshPayload {
            vertices: vec![MeshVertex::zeroed()],
            indices: Cow::Owned(vec![0]),
            vertex_count: 0,
            index_count: 0,
            refused: Some(counts),
        };
    }
    debug_assert_eq!(
        mesh.porosity.len(),
        vertex_count,
        "MeshData.porosity must hold one value per vertex"
    );
    let vertices: Vec<MeshVertex> = (0..vertex_count)
        .map(|v| MeshVertex {
            position: [
                mesh.positions[v * 3],
                mesh.positions[v * 3 + 1],
                mesh.positions[v * 3 + 2],
            ],
            normal: [
                mesh.normals[v * 3],
                mesh.normals[v * 3 + 1],
                mesh.normals[v * 3 + 2],
            ],
            color: [
                mesh.colors[v * 4],
                mesh.colors[v * 4 + 1],
                mesh.colors[v * 4 + 2],
                mesh.colors[v * 4 + 3],
            ],
            material: [
                mesh.materials[v * 3],
                mesh.materials[v * 3 + 1],
                mesh.materials[v * 3 + 2],
                mesh.porosity[v],
            ],
            uv: [mesh.uvs[v * 2], mesh.uvs[v * 2 + 1]],
            tangent: [
                mesh.tangents[v * 4],
                mesh.tangents[v * 4 + 1],
                mesh.tangents[v * 4 + 2],
                mesh.tangents[v * 4 + 3],
            ],
            weights: [
                mesh.weights[v * 4],
                mesh.weights[v * 4 + 1],
                mesh.weights[v * 4 + 2],
                mesh.weights[v * 4 + 3],
            ],
            bones: [
                mesh.bone_indices[v * 4],
                mesh.bone_indices[v * 4 + 1],
                mesh.bone_indices[v * 4 + 2],
                mesh.bone_indices[v * 4 + 3],
            ],
        })
        .collect();
    MeshPayload {
        vertices,
        indices: Cow::Borrowed(&mesh.indices),
        vertex_count: vertex_count as u32,
        index_count: mesh.indices.len() as u32,
        refused: None,
    }
}

/// Uploads an asset mesh's [`MeshData`] to GPU buffers: the vertex buffer and `u32` index buffer of
/// its [`mesh_payload`].
/// `material_bg` is the group-4 bind group the caller resolved for this mesh's material; it is stored
/// beside the buffers so the draw loop binds it without touching a cache.
fn upload_mesh_asset(
    device: &wgpu::Device,
    mesh: &MeshData,
    material_bg: wgpu::BindGroup,
) -> MeshAssetGpu {
    let payload = mesh_payload(mesh);
    let vertex_buffer = init_buffer(
        device,
        wgpu::BufferUsages::VERTEX,
        bytemuck::cast_slice(&payload.vertices),
    );
    let index_buffer = init_buffer(
        device,
        wgpu::BufferUsages::INDEX,
        bytemuck::cast_slice(&payload.indices),
    );
    MeshAssetGpu {
        vertices: vertex_buffer,
        indices: index_buffer,
        vertex_count: payload.vertex_count,
        index_count: payload.index_count,
        bounds: AssetBounds::of_mesh(mesh),
        double_sided: mesh.double_sided,
        cutout: mesh
            .textures
            .as_ref()
            .is_some_and(|t| t.alpha_cutoff.is_some()),
        material_bg,
        levels: Vec::new(),
        screen: Vec::new(),
        refused: payload.refused,
    }
}

/// Builds the vertex buffer for a procedural shape.
fn mesh_buffer(device: &wgpu::Device, shape: MeshShape) -> MeshBuffer {
    let vertices = mesh::vertices(shape);
    let buffer = init_buffer(
        device,
        wgpu::BufferUsages::VERTEX,
        bytemuck::cast_slice(&vertices),
    );
    MeshBuffer {
        buffer,
        vertex_count: vertices.len() as u32,
    }
}

fn sampler(device: &wgpu::Device, filter: wgpu::FilterMode) -> wgpu::Sampler {
    device.create_sampler(&wgpu::SamplerDescriptor {
        label: Some("ludion sampler"),
        address_mode_u: wgpu::AddressMode::ClampToEdge,
        address_mode_v: wgpu::AddressMode::ClampToEdge,
        address_mode_w: wgpu::AddressMode::ClampToEdge,
        mag_filter: filter,
        min_filter: filter,
        mipmap_filter: wgpu::MipmapFilterMode::Nearest,
        ..Default::default()
    })
}

/// The depth comparison sampler for hardware PCF against the shadow map. `compare: LessEqual` means a
/// tap passes (returns 1 = lit) where the fragment's biased light-space depth is at or in front of
/// the recorded occluder; linear filtering interpolates the per-tap comparison results across the 4
/// texels a tap covers, so the 3×3 shader taps become a smooth ≥3×3-effective PCF.
fn comparison_sampler(device: &wgpu::Device) -> wgpu::Sampler {
    device.create_sampler(&wgpu::SamplerDescriptor {
        label: Some("ludion shadow comparison sampler"),
        address_mode_u: wgpu::AddressMode::ClampToEdge,
        address_mode_v: wgpu::AddressMode::ClampToEdge,
        address_mode_w: wgpu::AddressMode::ClampToEdge,
        mag_filter: wgpu::FilterMode::Linear,
        min_filter: wgpu::FilterMode::Linear,
        mipmap_filter: wgpu::MipmapFilterMode::Nearest,
        compare: Some(wgpu::CompareFunction::LessEqual),
        ..Default::default()
    })
}

/// A persistent 1×1 `Depth32Float` texture used as the group-2 `shadow_tex` on a sunless frame, so the
/// static mesh pipeline layout always has a valid group-2 bind group. Its contents are undefined but
/// never sampled in practice (a sunless frame's zeroed `Sun` skips the shadow lookup).
fn depth_1x1(device: &wgpu::Device) -> GpuTexture {
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("ludion fallback shadow map"),
        size: wgpu::Extent3d {
            width: 1,
            height: 1,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: DEPTH_FORMAT,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
    });
    let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
    GpuTexture { texture, view }
}

/// A persistent 1×1 `R32Float` texture for [`Renderer::fallback_receivers`]; wgpu zero-initialises it.
fn receivers_1x1(device: &wgpu::Device) -> GpuTexture {
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("ludion fallback decal receivers"),
        size: wgpu::Extent3d {
            width: 1,
            height: 1,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::R32Float,
        usage: wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
    });
    let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
    GpuTexture { texture, view }
}

/// The composite uniform's LUT parameters: the domain minimum, `1 / (max - min)` per channel and the
/// mix strength.
#[derive(Clone, Copy)]
struct LutParams {
    min: [f32; 3],
    scale: [f32; 3],
    strength: f32,
}

/// The 1×1×1 3D stand-in for the composite's `lut_tex` on a frame without a LUT.
fn lut_1x1(device: &wgpu::Device) -> GpuTexture {
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("ludion fallback lut"),
        size: wgpu::Extent3d {
            width: 1,
            height: 1,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D3,
        format: HDR_FORMAT,
        usage: wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
    });
    let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
    GpuTexture { texture, view }
}

/// `v` clamped to `[0, 1]` as IEEE half-float bits, round-to-nearest-even; zero and subnormals
/// included.
pub(crate) fn unit_f32_to_f16_bits(v: f32) -> u16 {
    let v = if v.is_nan() { 0.0 } else { v.clamp(0.0, 1.0) };
    let bits = v.to_bits();
    let exponent = (bits >> 23) as i32 - 127;
    if exponent < -25 {
        return 0;
    }
    if exponent < -14 {
        // Subnormal half: the value in units of 2^-24, rounded to nearest even.
        let units = v * 16_777_216.0;
        let floor = units.floor();
        let tie = units - floor == 0.5;
        let up = units - floor > 0.5 || (tie && (floor as u32) % 2 == 1);
        return floor as u16 + u16::from(up);
    }
    let mantissa = bits & 0x007F_FFFF;
    let mut half = (((exponent + 15) as u32) << 10) | (mantissa >> 13);
    let rest = mantissa & 0x1FFF;
    if rest > 0x1000 || (rest == 0x1000 && half & 1 == 1) {
        half += 1;
    }
    half as u16
}

impl Renderer {
    /// The soft particle depth of `size`, a sampled [`DEPTH_FORMAT`] copy target for `scene_depth`.
    fn soft_depth(&self, device: &wgpu::Device, size: wgpu::Extent3d) -> wgpu::Texture {
        let mut cache = self.soft_depth_cache.borrow_mut();
        if cache.as_ref().is_none_or(|(cached, _)| *cached != size) {
            let texture = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("soft particle depth"),
                size,
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: DEPTH_FORMAT,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            });
            *cache = Some((size, texture));
        }
        cache.as_ref().expect("just filled").1.clone()
    }

    /// The scratch depth of `size`, a [`DEPTH_FORMAT`] attachment and copy target; its contents are
    /// whatever the last `nearest` group left, so a user copies `scene_depth` in first.
    fn scratch_depth(&self, device: &wgpu::Device, size: wgpu::Extent3d) -> wgpu::Texture {
        let mut cache = self.scratch_depth_cache.borrow_mut();
        if cache.as_ref().is_none_or(|(cached, _)| *cached != size) {
            let texture = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("blend nearest scratch depth"),
                size,
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: DEPTH_FORMAT,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            });
            *cache = Some((size, texture));
        }
        cache.as_ref().expect("just filled").1.clone()
    }

    /// The view of the scene's `.cube` LUT as a 3D [`HDR_FORMAT`] texture, uploaded once per content
    /// hash, plus the composite uniform's parameters. `None` (and the cache dropped) when the scene
    /// has no LUT.
    fn lut_view(&self, scene: &RenderScene) -> (Option<wgpu::TextureView>, Option<LutParams>) {
        let Some(data) = &scene.lut else {
            *self.lut_cache.borrow_mut() = None;
            return (None, None);
        };
        let lut = &data.lut;
        let mut cache = self.lut_cache.borrow_mut();
        if cache.as_ref().is_none_or(|(hash, _)| *hash != lut.hash) {
            let n = lut.size;
            let mut texels: Vec<u16> = Vec::with_capacity(lut.rgb.len() * 4);
            for row in &lut.rgb {
                texels.extend(row.iter().map(|&c| unit_f32_to_f16_bits(c)));
                texels.push(0x3C00);
            }
            let texture = self.gpu.device().create_texture(&wgpu::TextureDescriptor {
                label: Some("ludion cube lut"),
                size: wgpu::Extent3d {
                    width: n,
                    height: n,
                    depth_or_array_layers: n,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D3,
                format: HDR_FORMAT,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            });
            self.gpu.queue().write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &texture,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                bytemuck::cast_slice(&texels),
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(n * 8),
                    rows_per_image: Some(n),
                },
                wgpu::Extent3d {
                    width: n,
                    height: n,
                    depth_or_array_layers: n,
                },
            );
            let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
            *cache = Some((lut.hash, GpuTexture { texture, view }));
        }
        let view = cache.as_ref().map(|(_, texture)| texture.view.clone());
        let scale = std::array::from_fn(|c| 1.0 / (lut.domain_max[c] - lut.domain_min[c]));
        let params = LutParams {
            min: lut.domain_min,
            scale,
            strength: data.strength,
        };
        (view, Some(params))
    }
}

/// A persistent 1×1 [`HDR_FORMAT`] texture for [`Renderer::fallback_hdr`]: the stand-in bound wherever
/// a conditional HDR input's producing pass is absent from the graph, so a static layout always has a
/// valid view. Its contents are undefined and never sampled — every consumer branches on its own
/// uniform flag.
fn hdr_1x1(device: &wgpu::Device) -> GpuTexture {
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("ludion fallback hdr input"),
        size: wgpu::Extent3d {
            width: 1,
            height: 1,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: HDR_FORMAT,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
    });
    let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
    GpuTexture { texture, view }
}

/// Uploads the clustered light payload and binds all four of `@group(1)`'s entries: the header
/// uniform plus `light_list`, `cluster_table` and `cluster_lights` as read-only storage. The buffers
/// live exactly as long as the returned bind group holds them (wgpu ref-counts), which is why
/// nothing here is kept on the recorder.
fn lights_bind_group(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    upload: &LightUpload,
) -> wgpu::BindGroup {
    let storage = wgpu::BufferUsages::STORAGE;
    let header = init_buffer(
        device,
        wgpu::BufferUsages::UNIFORM,
        bytemuck::bytes_of(&upload.header),
    );
    let light_list = init_buffer(device, storage, bytemuck::cast_slice(&upload.lights));
    let cluster_table = init_buffer(device, storage, bytemuck::cast_slice(&upload.table));
    let cluster_lights = init_buffer(device, storage, bytemuck::cast_slice(&upload.indices));
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("ludion lights bind group"),
        layout,
        entries: &[
            wgpu::BindGroupEntry {
                binding: LIGHTS_BINDING,
                resource: header.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: LIGHT_LIST_BINDING,
                resource: light_list.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: CLUSTER_TABLE_BINDING,
                resource: cluster_table.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: CLUSTER_LIGHTS_BINDING,
                resource: cluster_lights.as_entire_binding(),
            },
        ],
    })
}

fn uniform_bind_group(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    buffer: &wgpu::Buffer,
) -> wgpu::BindGroup {
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("ludion uniform bind group"),
        layout,
        entries: &[wgpu::BindGroupEntry {
            binding: 0,
            resource: buffer.as_entire_binding(),
        }],
    })
}

/// A group-0 bind group pairing a uniform buffer (`camera` or `shadow_view`, both bound at
/// `uniform_binding`) with the bone-palette storage buffer — the shape mesh/prepass's `CameraSkin`
/// layout and shadow's `ShadowView` layout share once each carries the palette.
fn skin_bind_group(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    uniform_binding: u32,
    uniform_buf: &wgpu::Buffer,
    palette_buf: &wgpu::Buffer,
) -> wgpu::BindGroup {
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("ludion camera/shadow + bone palette bind group"),
        layout,
        entries: &[
            wgpu::BindGroupEntry {
                binding: uniform_binding,
                resource: uniform_buf.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: BONE_PALETTE_BINDING,
                resource: palette_buf.as_entire_binding(),
            },
        ],
    })
}

// --- Pipeline construction -----------------------------------------------------------------------

/// The reloadable renderer shaders — one per shipping pipeline. Each maps to exactly one pipeline
/// (the renderer has no many-to-one *shader-body* sharing), so a body reload
/// ([`Renderer::reload_body`]) recreates the single pipeline the changed file feeds. A shared
/// *snippet* edit is many-to-one, though — it recomposes every dependent body — so
/// [`Renderer::reload_snippet`] rebuilds all of them transactionally (decision 16). The render-graph
/// proving shaders (`gradient`/`vignette`) are out of scope — they live in `ludion-render-graph`,
/// below this crate, and never render a scene.
///
/// The discriminant indexes [`SHADERS`] and `Renderer::pipelines`, so a variant and its registry row
/// must stay in the same order (`shader_registry_rows_are_indexed_by_their_id`).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(crate) enum ShaderId {
    Mesh,
    Shadow,
    ShadowCutout,
    Prepass,
    Sky,
    SkyAtmosphere,
    SkyCloudMarch,
    SkyCloudLayer,
    GroundMarker,
    Sprite,
    Particle,
    Text,
    Ssao,
    Shafts,
    MediumScatter,
    MediumScatterBlur,
    DofCoc,
    Dof,
    BoxBlur,
    Threshold,
    BloomDown,
    BloomUp,
    LensDown,
    LensUp,
    Composite,
    Resolve,
    Upscale,
    Blit,
    ScreenEffect,
    UiRect,
    UiText,
    UiShape,
    UiPolygon,
    DebugLine,
    Reflections,
    SsrBlend,
    HizSeed,
    HizReduce,
    SsrColor,
    SsrTrace,
    SsrDebug,
    ProbeFace,
    ProbeDebug,
    Projector,
    LocalShadowDebug,
    ExposureMeterDebug,
    DecalReceiver,
    DecalLit,
    SurfaceRibbon,
    SmaaEdges,
    SmaaWeights,
    SmaaBlend,
    PaintTensor,
    PaintFilter,
    PaintDown,
    PaintBlend,
    SilhouetteMask,
    Rain,
    Trail,
    Terrain,
    TerrainPrepass,
    TerrainShadow,
    TerrainReceiver,
    Velocity,
    VelocityCamera,
    MotionBlur,
    MotionMax,
}

/// Everything about one shader that is a constant: its file name, its compiled-in body, the shared
/// snippets composed ahead of that body, and the bind group layouts its pipeline binds.
///
/// Adding a shader is a [`ShaderId`] variant plus a [`SHADERS`] row — plus a [`build_pipeline`] arm
/// for the genuinely per-shader part (vertex buffers, blend state, depth policy, color target).
struct ShaderDesc {
    /// The shader this row describes; must equal its index in [`SHADERS`].
    id: ShaderId,
    /// The `.wgsl` file name — the hot-reload key (a host or watcher forwards a full path, matched by
    /// its final component so absolute and relative forms both resolve).
    file_name: &'static str,
    /// The compiled-in body source (`include_str!`), minus the snippets composed ahead of it. Never
    /// compiled alone; always through [`Renderer::compose`] / [`builtin_composed`].
    body: &'static str,
    /// The shared snippets composed ahead of the body, in declared order — the renderer half of the
    /// decision-16 composition registry (mirrored by `ludion_shader_bindgen::COMPOSITIONS`; the two
    /// are byte-compared by `renderer_composition_matches_bindgen_registry`).
    snippets: &'static [Snippet],
    /// The bind group layouts the pipeline binds, in `@group` order.
    layouts: &'static [Option<LayoutId>],
}

/// The number of renderer shaders — the length of [`SHADERS`] and of `Renderer::pipelines`.
const SHADER_COUNT: usize = 67;

/// The per-shader registry, indexed by [`ShaderId`].
///
/// The shadow caster carries its own `ShadowView` uniform (distinct from mesh's `sun`) and needs
/// neither camera nor lights, so it composes only the bone palette; the sky reconstructs its view ray
/// from a self-contained `Sky` uniform and composes only the gradient it shares with the composite's
/// sky-coupled haze. Mesh group 2 is the mesh-only sun (uniform + shadow map +
/// comparison sampler), group 3 the mesh-only IBL environment and group 4 the per-draw material
/// maps; sprites and text carry none of them (`Plan/shadow-mapping.md` decision 3,
/// `Plan/environment-ibl.md`, `Plan/textured-pbr.md`).
const SHADERS: [ShaderDesc; SHADER_COUNT] = [
    ShaderDesc {
        id: ShaderId::Mesh,
        file_name: "mesh.wgsl",
        body: include_str!("shaders/mesh.wgsl"),
        snippets: &[
            Snippet::Camera,
            Snippet::TransparentLayer,
            Snippet::Skin,
            Snippet::ClusterGrid,
            Snippet::Lights,
            Snippet::Bayer,
            Snippet::Hdr,
            Snippet::Dfg,
            Snippet::Lobe,
            Snippet::SpecularIbl,
            Snippet::Probes,
            Snippet::GiProbe,
            Snippet::ViewRay,
            Snippet::Math,
            Snippet::RainOcclusion,
            Snippet::RainRipple,
            Snippet::Clouds,
            Snippet::ShadowBindings,
            Snippet::MeshShading,
            Snippet::Wet,
            Snippet::BlendEnv,
            Snippet::MeshMaterial,
        ],
        layouts: &[
            Some(LayoutId::CameraSkin),
            Some(LayoutId::Lights),
            Some(LayoutId::Sun),
            Some(LayoutId::EnvWet),
            Some(LayoutId::MeshMaterial),
        ],
    },
    ShaderDesc {
        id: ShaderId::Shadow,
        file_name: "shadow.wgsl",
        body: include_str!("shaders/shadow.wgsl"),
        // The bone palette, so a skinned mesh casts its deformed shadow rather than its rest pose.
        snippets: &[Snippet::Skin],
        layouts: &[Some(LayoutId::ShadowView)],
    },
    ShaderDesc {
        id: ShaderId::ShadowCutout,
        file_name: "shadow_cutout.wgsl",
        body: include_str!("shaders/shadow_cutout.wgsl"),
        // The bone palette, and the per-draw material for the mask test; group 4 sits where mesh and
        // prepass keep it, since bindgen unifies the material bindings by name.
        snippets: &[Snippet::Skin, Snippet::MeshMaterial],
        layouts: &[
            Some(LayoutId::ShadowView),
            None,
            None,
            None,
            Some(LayoutId::MeshMaterial),
        ],
    },
    ShaderDesc {
        id: ShaderId::Prepass,
        file_name: "prepass.wgsl",
        body: include_str!("shaders/prepass.wgsl"),
        // The camera to project with, the bone palette to skin with, and the shared dither tile so
        // the prepass discards exactly the fragments the scene pass will.
        snippets: &[
            Snippet::Camera,
            Snippet::Skin,
            Snippet::Bayer,
            Snippet::MeshMaterial,
        ],
        layouts: &[
            Some(LayoutId::CameraSkin),
            None,
            None,
            None,
            Some(LayoutId::MeshMaterial),
        ],
    },
    ShaderDesc {
        id: ShaderId::Sky,
        file_name: "sky.wgsl",
        body: include_str!("shaders/sky.wgsl"),
        snippets: &[
            Snippet::Depth,
            Snippet::ViewRay,
            Snippet::SkyGradient,
            Snippet::Clouds,
            Snippet::StarField,
            Snippet::SkyBody,
        ],
        layouts: &[Some(LayoutId::Sky)],
    },
    ShaderDesc {
        id: ShaderId::SkyAtmosphere,
        file_name: "sky_atmosphere.wgsl",
        body: include_str!("shaders/sky_atmosphere.wgsl"),
        snippets: &[
            Snippet::Depth,
            Snippet::ViewRay,
            Snippet::SkyGradient,
            Snippet::Clouds,
            Snippet::StarField,
            Snippet::SkyBody,
            Snippet::Atmosphere,
            Snippet::SkyView,
        ],
        layouts: &[Some(LayoutId::Sky), Some(LayoutId::AtmosphereLuts)],
    },
    ShaderDesc {
        id: ShaderId::SkyCloudMarch,
        file_name: "sky_cloud_march.wgsl",
        body: include_str!("shaders/sky_cloud_march.wgsl"),
        snippets: &[
            Snippet::Depth,
            Snippet::ViewRay,
            Snippet::SkyGradient,
            Snippet::Clouds,
            Snippet::StarField,
            Snippet::SkyBody,
            Snippet::Atmosphere,
            Snippet::SkyView,
            Snippet::CloudMarch,
            Snippet::SlabSky,
        ],
        layouts: &[
            Some(LayoutId::Sky),
            Some(LayoutId::AtmosphereLuts),
            Some(LayoutId::CloudSlab),
            Some(LayoutId::CloudDepth),
        ],
    },
    ShaderDesc {
        id: ShaderId::SkyCloudLayer,
        file_name: "sky_cloud_layer.wgsl",
        body: include_str!("shaders/sky_cloud_layer.wgsl"),
        snippets: &[
            Snippet::Depth,
            Snippet::ViewRay,
            Snippet::SkyGradient,
            Snippet::Clouds,
            Snippet::StarField,
            Snippet::SkyBody,
            Snippet::Atmosphere,
            Snippet::SkyView,
            Snippet::CloudMarch,
            Snippet::SlabSky,
        ],
        layouts: &[
            Some(LayoutId::Sky),
            Some(LayoutId::AtmosphereLuts),
            Some(LayoutId::CloudSlab),
            Some(LayoutId::CloudLayer),
        ],
    },
    ShaderDesc {
        id: ShaderId::GroundMarker,
        file_name: "ground_marker.wgsl",
        body: include_str!("shaders/ground_marker.wgsl"),
        // The camera to project the flat quad with, and nothing else: markers are unlit, so the
        // clustered light set they would otherwise compose has nothing to contribute.
        snippets: &[Snippet::Camera, Snippet::RoundedBox, Snippet::Quad],
        layouts: &[Some(LayoutId::Camera), Some(LayoutId::GroundMarkerProfiles)],
    },
    ShaderDesc {
        id: ShaderId::Sprite,
        file_name: "sprite.wgsl",
        body: include_str!("shaders/sprite.wgsl"),
        snippets: &[
            Snippet::Camera,
            Snippet::TransparentLayer,
            Snippet::ClusterGrid,
            Snippet::Lights,
            Snippet::Clouds,
            Snippet::BillboardLight,
            Snippet::Quad,
        ],
        layouts: &[
            Some(LayoutId::Camera),
            Some(LayoutId::Lights),
            Some(LayoutId::SpriteTex),
        ],
    },
    ShaderDesc {
        id: ShaderId::Particle,
        file_name: "particle.wgsl",
        body: include_str!("shaders/particle.wgsl"),
        // The camera to billboard against and the sprite's light rule, which a lit instance runs
        // once per centre in the vertex stage; an unlit instance never reads the light set. A
        // shadowed one also takes the shadow taps, so the sun group rides at 2. The sheet texture
        // and the soft fade's scene depth ride at 3.
        snippets: &[
            Snippet::Camera,
            Snippet::TransparentLayer,
            Snippet::ClusterGrid,
            Snippet::Lights,
            Snippet::Clouds,
            Snippet::BillboardLight,
            Snippet::Quad,
            Snippet::SoftFalloff,
            Snippet::ShadowBindings,
            Snippet::BillboardShadowed,
            Snippet::WorldFromDepth,
        ],
        layouts: &[
            Some(LayoutId::Camera),
            Some(LayoutId::Lights),
            Some(LayoutId::Sun),
            Some(LayoutId::ParticleTex),
        ],
    },
    ShaderDesc {
        id: ShaderId::Text,
        file_name: "text.wgsl",
        body: include_str!("shaders/text.wgsl"),
        snippets: &[Snippet::Camera, Snippet::TransparentLayer, Snippet::Glyph],
        layouts: &[Some(LayoutId::Camera), Some(LayoutId::Atlas)],
    },
    ShaderDesc {
        id: ShaderId::Ssao,
        file_name: "ssao.wgsl",
        body: include_str!("shaders/ssao.wgsl"),
        // `bayer.wgsl` supplies the estimator's per-pixel rotation, whose period `ssao_blur` cancels.
        snippets: &[
            Snippet::FullscreenVs,
            Snippet::Bayer,
            Snippet::Math,
            Snippet::WorldFromDepth,
        ],
        layouts: &[Some(LayoutId::Ssao)],
    },
    ShaderDesc {
        id: ShaderId::Shafts,
        file_name: "shafts.wgsl",
        body: include_str!("shaders/shafts.wgsl"),
        // `bayer.wgsl` supplies the march's per-pixel step offset, whose period `shafts_blur` cancels;
        // `medium.wgsl` the optical depth and local density the composite's haze reads from too.
        snippets: &[
            Snippet::FullscreenVs,
            Snippet::Bayer,
            Snippet::Medium,
            Snippet::Clouds,
        ],
        layouts: &[Some(LayoutId::Shafts)],
    },
    ShaderDesc {
        id: ShaderId::MediumScatter,
        file_name: "medium_scatter.wgsl",
        body: include_str!("shaders/medium_scatter.wgsl"),
        snippets: &[Snippet::FullscreenVs, Snippet::Bayer, Snippet::Medium],
        layouts: &[
            Some(LayoutId::MediumScatter),
            Some(LayoutId::MediumScatterGi),
        ],
    },
    ShaderDesc {
        id: ShaderId::MediumScatterBlur,
        file_name: "medium_scatter_blur.wgsl",
        body: include_str!("shaders/medium_scatter_blur.wgsl"),
        snippets: &[Snippet::FullscreenVs],
        layouts: &[Some(LayoutId::MediumScatterBlur)],
    },
    ShaderDesc {
        id: ShaderId::DofCoc,
        file_name: "dof_coc.wgsl",
        body: include_str!("shaders/dof_coc.wgsl"),
        snippets: &[Snippet::FullscreenVs, Snippet::Hdr, Snippet::WorldFromDepth],
        layouts: &[Some(LayoutId::DofCoc)],
    },
    ShaderDesc {
        id: ShaderId::Dof,
        file_name: "dof.wgsl",
        body: include_str!("shaders/dof.wgsl"),
        // No `bayer.wgsl`: the gather is a fixed spiral filter, not a dithered estimator, so it has no
        // period to cancel and no blur pass behind it.
        snippets: &[Snippet::FullscreenVs],
        layouts: &[Some(LayoutId::Dof)],
    },
    ShaderDesc {
        id: ShaderId::BoxBlur,
        file_name: "box_blur.wgsl",
        body: include_str!("shaders/box_blur.wgsl"),
        snippets: &[Snippet::FullscreenVs],
        layouts: &[Some(LayoutId::BoxBlur)],
    },
    ShaderDesc {
        id: ShaderId::Threshold,
        file_name: "threshold.wgsl",
        body: include_str!("shaders/threshold.wgsl"),
        snippets: &[Snippet::FullscreenVs, Snippet::Hdr],
        layouts: &[Some(LayoutId::Threshold)],
    },
    ShaderDesc {
        id: ShaderId::BloomDown,
        file_name: "bloom_down.wgsl",
        body: include_str!("shaders/bloom_down.wgsl"),
        snippets: &[Snippet::FullscreenVs, Snippet::Hdr],
        layouts: &[Some(LayoutId::BloomDown)],
    },
    ShaderDesc {
        id: ShaderId::BloomUp,
        file_name: "bloom_up.wgsl",
        body: include_str!("shaders/bloom_up.wgsl"),
        snippets: &[Snippet::FullscreenVs, Snippet::Hdr],
        layouts: &[Some(LayoutId::BloomUp)],
    },
    ShaderDesc {
        id: ShaderId::LensDown,
        file_name: "lens_down.wgsl",
        body: include_str!("shaders/lens_down.wgsl"),
        snippets: &[Snippet::FullscreenVs, Snippet::Hdr],
        layouts: &[Some(LayoutId::LensDown)],
    },
    ShaderDesc {
        id: ShaderId::LensUp,
        file_name: "lens_up.wgsl",
        body: include_str!("shaders/lens_up.wgsl"),
        snippets: &[Snippet::FullscreenVs, Snippet::Hdr],
        layouts: &[Some(LayoutId::LensUp)],
    },
    ShaderDesc {
        id: ShaderId::Composite,
        file_name: "composite.wgsl",
        body: include_str!("shaders/composite.wgsl"),
        snippets: &[
            Snippet::FullscreenVs,
            Snippet::Bayer,
            Snippet::Medium,
            Snippet::SkyGradient,
            Snippet::SkyView,
            Snippet::ViewRay,
            Snippet::Hdr,
            Snippet::Srgb,
            Snippet::OutputEncode,
        ],
        layouts: &[Some(LayoutId::Composite)],
    },
    ShaderDesc {
        id: ShaderId::Resolve,
        file_name: "resolve.wgsl",
        body: include_str!("shaders/resolve.wgsl"),
        snippets: &[
            Snippet::FullscreenVs,
            Snippet::Bayer,
            Snippet::Srgb,
            Snippet::OutputEncode,
        ],
        layouts: &[Some(LayoutId::Resolve)],
    },
    ShaderDesc {
        id: ShaderId::Upscale,
        file_name: "upscale.wgsl",
        body: include_str!("shaders/upscale.wgsl"),
        snippets: &[
            Snippet::FullscreenVs,
            Snippet::Bayer,
            Snippet::Srgb,
            Snippet::OutputEncode,
        ],
        layouts: &[Some(LayoutId::Upscale)],
    },
    ShaderDesc {
        id: ShaderId::Blit,
        file_name: "blit.wgsl",
        body: include_str!("shaders/blit.wgsl"),
        snippets: &[Snippet::FullscreenVs],
        layouts: &[Some(LayoutId::Src)],
    },
    ShaderDesc {
        id: ShaderId::ScreenEffect,
        file_name: "screen_effect.wgsl",
        body: include_str!("shaders/screen_effect.wgsl"),
        snippets: &[Snippet::Bayer, Snippet::Srgb, Snippet::OutputEncode],
        layouts: &[Some(LayoutId::ScreenEffect)],
    },
    ShaderDesc {
        id: ShaderId::UiRect,
        file_name: "ui_rect.wgsl",
        body: include_str!("shaders/ui_rect.wgsl"),
        snippets: &[],
        layouts: &[Some(LayoutId::Ui), Some(LayoutId::Rect)],
    },
    ShaderDesc {
        id: ShaderId::UiText,
        file_name: "ui_text.wgsl",
        body: include_str!("shaders/ui_text.wgsl"),
        snippets: &[Snippet::Glyph],
        layouts: &[Some(LayoutId::Ui), Some(LayoutId::Atlas)],
    },
    ShaderDesc {
        id: ShaderId::UiShape,
        file_name: "ui_shape.wgsl",
        body: include_str!("shaders/ui_shape.wgsl"),
        snippets: &[],
        layouts: &[Some(LayoutId::Ui)],
    },
    ShaderDesc {
        id: ShaderId::UiPolygon,
        file_name: "ui_polygon.wgsl",
        body: include_str!("shaders/ui_polygon.wgsl"),
        snippets: &[],
        layouts: &[Some(LayoutId::Ui)],
    },
    ShaderDesc {
        id: ShaderId::DebugLine,
        file_name: "debug_line.wgsl",
        body: include_str!("shaders/debug_line.wgsl"),
        // The camera to project the world-space endpoints with; group 1 is the scene depth the
        // x-ray test reads plus the output extent that maps a fragment onto it.
        snippets: &[Snippet::Camera],
        layouts: &[Some(LayoutId::Camera), Some(LayoutId::DebugLine)],
    },
    ShaderDesc {
        id: ShaderId::Reflections,
        file_name: "reflections.wgsl",
        body: include_str!("shaders/reflections.wgsl"),
        snippets: &[
            Snippet::FullscreenVs,
            Snippet::ViewRay,
            Snippet::Hdr,
            Snippet::Lobe,
            Snippet::Dfg,
            Snippet::SpecularIbl,
            Snippet::ClusterGrid,
            Snippet::Probes,
            Snippet::GiProbe,
        ],
        layouts: &[Some(LayoutId::Reflections)],
    },
    ShaderDesc {
        id: ShaderId::SsrBlend,
        file_name: "ssr_blend.wgsl",
        body: include_str!("shaders/ssr_blend.wgsl"),
        snippets: &[
            Snippet::FullscreenVs,
            Snippet::ViewRay,
            Snippet::Hdr,
            Snippet::Dfg,
            Snippet::Ssr,
        ],
        layouts: &[Some(LayoutId::SsrBlend)],
    },
    ShaderDesc {
        id: ShaderId::HizSeed,
        file_name: "hiz_seed.wgsl",
        body: include_str!("shaders/hiz_seed.wgsl"),
        snippets: &[Snippet::FullscreenVs, Snippet::Footprint],
        layouts: &[Some(LayoutId::HizSeed)],
    },
    ShaderDesc {
        id: ShaderId::HizReduce,
        file_name: "hiz_reduce.wgsl",
        body: include_str!("shaders/hiz_reduce.wgsl"),
        snippets: &[Snippet::FullscreenVs, Snippet::Footprint],
        layouts: &[Some(LayoutId::HizReduce)],
    },
    ShaderDesc {
        id: ShaderId::SsrColor,
        file_name: "ssr_color.wgsl",
        body: include_str!("shaders/ssr_color.wgsl"),
        snippets: &[Snippet::FullscreenVs, Snippet::Hdr, Snippet::Footprint],
        layouts: &[Some(LayoutId::SsrColor)],
    },
    ShaderDesc {
        id: ShaderId::SsrTrace,
        file_name: "ssr_trace.wgsl",
        body: include_str!("shaders/ssr_trace.wgsl"),
        snippets: &[
            Snippet::FullscreenVs,
            Snippet::ViewRay,
            Snippet::Hdr,
            Snippet::Lobe,
            Snippet::Ssr,
        ],
        layouts: &[Some(LayoutId::SsrTrace)],
    },
    ShaderDesc {
        id: ShaderId::SsrDebug,
        file_name: "ssr_debug.wgsl",
        body: include_str!("shaders/ssr_debug.wgsl"),
        snippets: &[Snippet::FullscreenVs, Snippet::Srgb],
        layouts: &[Some(LayoutId::SsrDebug)],
    },
    ShaderDesc {
        id: ShaderId::ProbeFace,
        file_name: "probe_face.wgsl",
        body: include_str!("shaders/probe_face.wgsl"),
        snippets: &[Snippet::FullscreenVs, Snippet::Hdr],
        layouts: &[Some(LayoutId::ProbeFace)],
    },
    ShaderDesc {
        id: ShaderId::ProbeDebug,
        file_name: "probe_debug.wgsl",
        body: include_str!("shaders/probe_debug.wgsl"),
        snippets: &[
            Snippet::FullscreenVs,
            Snippet::ClusterGrid,
            Snippet::Probes,
            Snippet::Srgb,
        ],
        layouts: &[Some(LayoutId::ProbeDebug)],
    },
    ShaderDesc {
        id: ShaderId::Projector,
        file_name: "projector.wgsl",
        body: include_str!("shaders/projector.wgsl"),
        snippets: &[
            Snippet::RoundedBox,
            Snippet::Decal,
            Snippet::SoftFalloff,
            Snippet::WorldFromDepth,
        ],
        layouts: &[Some(LayoutId::Projector), Some(LayoutId::ProjectorMap)],
    },
    ShaderDesc {
        id: ShaderId::LocalShadowDebug,
        file_name: "local_shadow_debug.wgsl",
        body: include_str!("shaders/local_shadow_debug.wgsl"),
        snippets: &[Snippet::FullscreenVs, Snippet::Srgb],
        layouts: &[Some(LayoutId::LocalShadowDebug)],
    },
    ShaderDesc {
        id: ShaderId::ExposureMeterDebug,
        file_name: "exposure_meter_debug.wgsl",
        body: include_str!("shaders/exposure_meter_debug.wgsl"),
        snippets: &[Snippet::FullscreenVs],
        layouts: &[Some(LayoutId::ExposureMeterDebug)],
    },
    ShaderDesc {
        id: ShaderId::DecalReceiver,
        file_name: "decal_receiver.wgsl",
        body: include_str!("shaders/decal_receiver.wgsl"),
        // The prepass's vertex stage, dither and cutout test: the camera, the bone palette, the tile
        // and the per-draw material.
        snippets: &[
            Snippet::Camera,
            Snippet::Skin,
            Snippet::Bayer,
            Snippet::MeshMaterial,
        ],
        layouts: &[
            Some(LayoutId::CameraSkin),
            Some(LayoutId::DecalReceiver),
            None,
            None,
            Some(LayoutId::MeshMaterial),
        ],
    },
    ShaderDesc {
        id: ShaderId::DecalLit,
        file_name: "decal_lit.wgsl",
        body: include_str!("shaders/decal_lit.wgsl"),
        // The projector's box volume under the mesh lighting: the camera, the clustered lights, the
        // mesh shading's own dependencies and the decal instance, behind the fullscreen stage the
        // surface copy draws with.
        snippets: &[
            Snippet::FullscreenVs,
            Snippet::Camera,
            Snippet::ClusterGrid,
            Snippet::Lights,
            Snippet::Hdr,
            Snippet::Dfg,
            Snippet::GiProbe,
            Snippet::ViewRay,
            Snippet::Math,
            Snippet::RainOcclusion,
            Snippet::RainRipple,
            Snippet::Clouds,
            Snippet::ShadowBindings,
            Snippet::MeshShading,
            Snippet::Decal,
        ],
        layouts: &[
            Some(LayoutId::Camera),
            Some(LayoutId::Lights),
            Some(LayoutId::Sun),
            Some(LayoutId::Env),
            Some(LayoutId::DecalLit),
        ],
    },
    ShaderDesc {
        id: ShaderId::SurfaceRibbon,
        file_name: "surface_ribbon.wgsl",
        body: include_str!("shaders/surface_ribbon.wgsl"),
        // `decal_lit`'s composition, with its own group 4.
        snippets: &[
            Snippet::FullscreenVs,
            Snippet::Camera,
            Snippet::ClusterGrid,
            Snippet::Lights,
            Snippet::Hdr,
            Snippet::Dfg,
            Snippet::GiProbe,
            Snippet::ViewRay,
            Snippet::Math,
            Snippet::RainOcclusion,
            Snippet::RainRipple,
            Snippet::Clouds,
            Snippet::ShadowBindings,
            Snippet::MeshShading,
            Snippet::Decal,
        ],
        layouts: &[
            Some(LayoutId::Camera),
            Some(LayoutId::Lights),
            Some(LayoutId::Sun),
            Some(LayoutId::Env),
            Some(LayoutId::SurfaceRibbon),
        ],
    },
    ShaderDesc {
        id: ShaderId::SmaaEdges,
        file_name: "smaa_edges.wgsl",
        body: include_str!("shaders/smaa_edges.wgsl"),
        snippets: &[Snippet::FullscreenVs, Snippet::Srgb],
        layouts: &[Some(LayoutId::SmaaEdges)],
    },
    ShaderDesc {
        id: ShaderId::SmaaWeights,
        file_name: "smaa_weights.wgsl",
        body: include_str!("shaders/smaa_weights.wgsl"),
        snippets: &[Snippet::FullscreenVs],
        layouts: &[Some(LayoutId::SmaaWeights)],
    },
    ShaderDesc {
        id: ShaderId::SmaaBlend,
        file_name: "smaa_blend.wgsl",
        body: include_str!("shaders/smaa_blend.wgsl"),
        snippets: &[
            Snippet::FullscreenVs,
            Snippet::Bayer,
            Snippet::Srgb,
            Snippet::OutputEncode,
        ],
        layouts: &[Some(LayoutId::SmaaBlend)],
    },
    ShaderDesc {
        id: ShaderId::PaintTensor,
        file_name: "paint_tensor.wgsl",
        body: include_str!("shaders/paint_tensor.wgsl"),
        snippets: &[Snippet::FullscreenVs],
        layouts: &[Some(LayoutId::PaintTensor)],
    },
    ShaderDesc {
        id: ShaderId::PaintFilter,
        file_name: "paint_filter.wgsl",
        body: include_str!("shaders/paint_filter.wgsl"),
        snippets: &[
            Snippet::FullscreenVs,
            Snippet::Bayer,
            Snippet::Srgb,
            Snippet::OutputEncode,
            Snippet::WorldFromDepth,
            Snippet::PaintFalloff,
        ],
        layouts: &[Some(LayoutId::PaintFilter)],
    },
    ShaderDesc {
        id: ShaderId::PaintDown,
        file_name: "paint_down.wgsl",
        body: include_str!("shaders/paint_down.wgsl"),
        snippets: &[Snippet::FullscreenVs],
        layouts: &[Some(LayoutId::PaintDown)],
    },
    ShaderDesc {
        id: ShaderId::PaintBlend,
        file_name: "paint_blend.wgsl",
        body: include_str!("shaders/paint_blend.wgsl"),
        snippets: &[
            Snippet::FullscreenVs,
            Snippet::Bayer,
            Snippet::Srgb,
            Snippet::OutputEncode,
            Snippet::WorldFromDepth,
            Snippet::PaintFalloff,
        ],
        layouts: &[Some(LayoutId::PaintBlend)],
    },
    ShaderDesc {
        id: ShaderId::SilhouetteMask,
        file_name: "silhouette_mask.wgsl",
        body: include_str!("shaders/silhouette_mask.wgsl"),
        // The prepass's inputs minus the dither tile: the mask draws no fade discard.
        snippets: &[Snippet::Camera, Snippet::Skin, Snippet::MeshMaterial],
        layouts: &[
            Some(LayoutId::CameraSkin),
            None,
            None,
            None,
            Some(LayoutId::MeshMaterial),
        ],
    },
    ShaderDesc {
        id: ShaderId::Rain,
        file_name: "rain.wgsl",
        body: include_str!("shaders/rain.wgsl"),
        // The particle's inputs: the camera, and the light set a lit streak shades its centre with.
        snippets: &[
            Snippet::Camera,
            Snippet::TransparentLayer,
            Snippet::ClusterGrid,
            Snippet::Lights,
            Snippet::Clouds,
            Snippet::BillboardLight,
            Snippet::Quad,
            Snippet::RainOcclusion,
            Snippet::RainRipple,
            Snippet::ShadowBindings,
            Snippet::BillboardShadowed,
        ],
        layouts: &[
            Some(LayoutId::Camera),
            Some(LayoutId::Lights),
            Some(LayoutId::Sun),
            Some(LayoutId::Rain),
        ],
    },
    ShaderDesc {
        id: ShaderId::Trail,
        file_name: "trail.wgsl",
        body: include_str!("shaders/trail.wgsl"),
        snippets: &[Snippet::Camera, Snippet::TransparentLayer],
        layouts: &[Some(LayoutId::Camera)],
    },
    ShaderDesc {
        id: ShaderId::Terrain,
        file_name: "terrain.wgsl",
        body: include_str!("shaders/terrain.wgsl"),
        // The mesh's lighting and wetness without its material or skin; the groups the mesh binds
        // stay bound for the ground, and group 4 is the terrain's own.
        snippets: &[
            Snippet::Camera,
            Snippet::TransparentLayer,
            Snippet::ClusterGrid,
            Snippet::Lights,
            Snippet::Bayer,
            Snippet::Hdr,
            Snippet::Dfg,
            Snippet::Lobe,
            Snippet::SpecularIbl,
            Snippet::Probes,
            Snippet::GiProbe,
            Snippet::ViewRay,
            Snippet::Math,
            Snippet::RainOcclusion,
            Snippet::RainRipple,
            Snippet::Clouds,
            Snippet::ShadowBindings,
            Snippet::MeshShading,
            Snippet::Wet,
            Snippet::BlendEnv,
            Snippet::Terrain,
            Snippet::TerrainFar,
        ],
        layouts: &[
            Some(LayoutId::CameraSkin),
            Some(LayoutId::Lights),
            Some(LayoutId::Sun),
            Some(LayoutId::EnvWet),
            Some(LayoutId::Terrain),
        ],
    },
    ShaderDesc {
        id: ShaderId::TerrainPrepass,
        file_name: "terrain_prepass.wgsl",
        body: include_str!("shaders/terrain_prepass.wgsl"),
        snippets: &[Snippet::Camera, Snippet::Terrain, Snippet::TerrainFar],
        layouts: &[
            Some(LayoutId::CameraSkin),
            None,
            None,
            None,
            Some(LayoutId::Terrain),
        ],
    },
    ShaderDesc {
        id: ShaderId::TerrainShadow,
        file_name: "terrain_shadow.wgsl",
        body: include_str!("shaders/terrain_shadow.wgsl"),
        // The bone palette goes unused; it keeps group 0 the one the sun's casters bind.
        snippets: &[Snippet::Skin, Snippet::Terrain],
        layouts: &[
            Some(LayoutId::ShadowView),
            None,
            None,
            None,
            Some(LayoutId::TerrainShadow),
        ],
    },
    ShaderDesc {
        id: ShaderId::TerrainReceiver,
        file_name: "terrain_receiver.wgsl",
        body: include_str!("shaders/terrain_receiver.wgsl"),
        snippets: &[Snippet::Camera, Snippet::Terrain, Snippet::TerrainFar],
        layouts: &[
            Some(LayoutId::CameraSkin),
            Some(LayoutId::TerrainReceiver),
            None,
            None,
            Some(LayoutId::Terrain),
        ],
    },
    ShaderDesc {
        id: ShaderId::Velocity,
        file_name: "velocity.wgsl",
        body: include_str!("shaders/velocity.wgsl"),
        snippets: &[
            Snippet::Camera,
            Snippet::Skin,
            Snippet::Bayer,
            Snippet::MeshMaterial,
        ],
        layouts: &[
            Some(LayoutId::CameraSkin),
            Some(LayoutId::Velocity),
            None,
            None,
            Some(LayoutId::MeshMaterial),
        ],
    },
    ShaderDesc {
        id: ShaderId::VelocityCamera,
        file_name: "velocity_camera.wgsl",
        body: include_str!("shaders/velocity_camera.wgsl"),
        snippets: &[Snippet::FullscreenVs, Snippet::Depth],
        layouts: &[Some(LayoutId::VelocityCamera)],
    },
    ShaderDesc {
        id: ShaderId::MotionBlur,
        file_name: "motion_blur.wgsl",
        body: include_str!("shaders/motion_blur.wgsl"),
        snippets: &[Snippet::FullscreenVs, Snippet::Bayer, Snippet::Hdr],
        layouts: &[Some(LayoutId::MotionBlur)],
    },
    ShaderDesc {
        id: ShaderId::MotionMax,
        file_name: "motion_max.wgsl",
        body: include_str!("shaders/motion_max.wgsl"),
        snippets: &[Snippet::FullscreenVs],
        layouts: &[Some(LayoutId::MotionMax)],
    },
];

impl ShaderId {
    /// This shader's registry row.
    fn desc(self) -> &'static ShaderDesc {
        &SHADERS[self as usize]
    }

    /// Every reloadable renderer shader, in registry order (snippet-reload dependents, path lookup,
    /// the composition drift test).
    pub(crate) fn all() -> impl Iterator<Item = ShaderId> {
        SHADERS.iter().map(|desc| desc.id)
    }

    /// This shader's `.wgsl` file name.
    pub(crate) fn file_name(self) -> &'static str {
        self.desc().file_name
    }

    /// The shared snippets composed ahead of this shader's body, in declared order.
    pub(crate) fn snippets(self) -> &'static [Snippet] {
        self.desc().snippets
    }

    /// The compiled-in *body* source.
    fn body_source(self) -> &'static str {
        self.desc().body
    }

    /// The debug label for this shader's module, pipeline layout and pipeline: its file name without
    /// the extension.
    fn label(self) -> &'static str {
        self.file_name().trim_end_matches(".wgsl")
    }
}

/// A shared WGSL snippet composed ahead of the shaders that use it (Plan/shader-bindgen.md decision
/// 16), so a declaration lives in one place instead of copy-pasted across shaders. The mapping from a
/// shader to its snippets is [`ShaderId::snippets`]; a snippet edit hot-reloads every dependent
/// pipeline (`Renderer::reload_snippet`).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(crate) enum Snippet {
    /// `Camera` uniform struct + its `@group(0)` binding (mesh, sprite, particle, text, ground
    /// marker).
    Camera,
    /// The cluster grid's consts and `cluster_cell`, binding-free (`lights.wgsl`'s index, the
    /// reflections pass's probe masks).
    ClusterGrid,
    /// `ShadeProbe`, `probe_weight`, `probe_lookup`, `probe_ratio` and `probe_relit`, binding-free
    /// (reflections; the twins of `probe.rs`).
    Probes,
    /// The GI bake's ray set and geometry helpers (`GiBinParams`, `ray_direction`, `nonzero`,
    /// `cell_center`, `bin_cell_of`), binding-free (the bake and the injection compute shaders).
    GiRays,
    /// The clustered-forward light set: the grid consts, the `Light`/`LightHeader` structs, all four
    /// `@group(1)` bindings and the `cluster_slice` lookup (mesh, sprite, particle).
    Lights,
    /// The fullscreen-triangle `VsOut` + `vs_main` (blit, blur, threshold, composite).
    FullscreenVs,
    /// The `BAYER4` ordered dither tile (mesh's screen-door fade, the output dither, the SSAO
    /// rotation, the light-shaft march's step offset).
    Bayer,
    /// The participating medium's geometry — its optical depth and local density as functions of
    /// distance and world height (the composite's analytic haze, the light-shaft march).
    Medium,
    /// The `Environment`'s authored sky radiance as a function of direction (the sky background, the
    /// composite's sky-coupled ambient in-scatter, the IBL bake's cube and diffuse sky).
    SkyGradient,
    /// The procedural cloud layer's density, plane hit and sun share, binding-free (sky, mesh,
    /// decal_lit, terrain, the light-shaft march).
    Clouds,
    /// The GPU bone palette's `@group(0) @binding(1)` storage buffer and the `skin_matrix` blend
    /// function (mesh, prepass, shadow — Plan/skeletal-animation.md).
    Skin,
    /// The scene radiance ceiling `HDR_CEILING` and `hdr_safe`, which keeps a lit value below
    /// half-float overflow and reads a NaN as zero (mesh, and the bloom chain's threshold and
    /// pyramid).
    Hdr,
    /// `specular_cube_lod`, the specular cube's lod for a roughness (`specular_ibl.wgsl`, so the
    /// reflections pass; the twin of `lobe.rs::cube_lod`).
    Lobe,
    /// `visibility_smith` and the multi-scatter DFG compensation (`dfg_energy`, `dfg_specular`),
    /// binding-free (mesh, reflections, ssr_blend, and the `ibl.wgsl` compute).
    Dfg,
    /// `sky_specular`, the sky's specular IBL for a surface point, binding-free (reflections).
    SpecularIbl,
    /// `sh_l1` and `sky_visibility_at`, the one read of the sky-visibility probe volume,
    /// binding-free (mesh, reflections).
    GiProbe,
    /// The sun and local-light shadow bindings, `@group(2)` (mesh, decal_lit).
    ShadowBindings,
    /// The mesh lighting — groups 2–3 and `shade` (mesh).
    MeshShading,
    /// The per-draw material maps and flags — `@group(4)`, the cutout and back-face tests (mesh,
    /// prepass).
    MeshMaterial,
    /// The pyramid footprint rule — a child texel's source interval and the texels it touches,
    /// binding-free (the Hi-Z and SSR colour pyramids).
    Footprint,
    /// `ssr_confidence` and `ssr_source_pixel`, the SSR trace's shared pure functions, binding-free
    /// (the trace; the twin of `ssr_trace.rs::confidence`).
    Ssr,
    /// `linear_to_srgb` / `srgb_to_linear`, the transfer pair, binding-free (composite,
    /// ssr_debug, probe_debug).
    Srgb,
    /// `grain_offset` and `encoded_output`, the grain and ordered output dither applied in the encoded
    /// domain, binding-free (composite, smaa_blend, resolve, upscale).
    OutputEncode,
    /// `paint_strength`, the painterly filter's depth falloff, binding-free (paint_filter,
    /// paint_blend).
    PaintFalloff,
    /// The glyph-atlas `@group(1)` bindings, the shared `VsOut` and the coverage `fs_main` (text,
    /// ui_text).
    Glyph,
    /// `sd_rounded_box`, the disc-and-capsule footprint distance, binding-free (ground_marker,
    /// projector).
    RoundedBox,
    /// `ProjectorDecal`, the unit-cube vertex, the angle fade and the map gradient clamp,
    /// binding-free (projector, decal_lit).
    Decal,
    /// `shade_two_sided` and `billboard_sun_cloud`, the light rule of a flat camera-facing billboard
    /// (sprite, a lit particle's centre, a rain streak); needs the `Camera`, `Lights` and `Clouds`
    /// snippets ahead of it.
    BillboardLight,
    /// `sun_tap`, `local_tap`, `hg4pi` and `shade_billboard_shadowed`: `shade_two_sided` with one shadow tap
    /// per light and a forward-scatter lobe (rain); needs `Camera`, `Lights` and `ShadowBindings` ahead of it.
    BillboardShadowed,
    /// `view_to_eye` and `view_from_eye`, which pick an orthographic camera's single view direction
    /// over the per-pixel vector to the eye, binding-free (mesh, decal_lit, sky, reflections,
    /// ssr_blend, ssr_trace).
    ViewRay,
    /// `transparent_layer`, the value a layer fragment writes into the `Rg16Float` transparent layer
    /// (sprite, particle, text); needs the `Camera` snippet ahead of it.
    TransparentLayer,
    /// `PI` and `TAU`, binding-free (mesh, decal_lit, the `ibl.wgsl`, `gi_bake.wgsl` and `gi_inject.wgsl`
    /// computes, ssao).
    Math,
    /// `CORNERS` and `QUAD_PAD`, the quad every billboard-like pass draws, binding-free
    /// (ground_marker, particle, sprite).
    Quad,
    /// `SOFT_FALLOFF`, the soft-edge gaussian exponent, binding-free (particle, projector).
    SoftFalloff,
    /// `world_from_depth`, a pixel's world position from its stored device depth and the pass's
    /// `inv_view_proj`, binding-free (ssao, projector, dof_coc).
    WorldFromDepth,
    /// `occluder_top`, the height of the nearest shadow caster over a world point in the overhead
    /// rain-occlusion map, binding-free (rain, mesh, terrain).
    RainOcclusion,
    /// `ripple_slope` and `ripple_normal`, the stateless ripple field of standing water, plus the
    /// `pcg`/`unit_hash` rounds, binding-free (rain, mesh, decal_lit, terrain).
    RainRipple,
    /// The terrain's `@group(4)` bindings, `terrain_vertex` and `terrain_normal_at` (terrain,
    /// terrain_prepass, terrain_receiver, terrain_shadow).
    Terrain,
    /// The far ring's `@group(4)` bindings and `terrain_far_vertex` (terrain, terrain_prepass,
    /// terrain_receiver).
    TerrainFar,
    /// `wet_map`, `surface_wetness`, `wet_albedo`, `wet_roughness` and the rain view's tint (mesh,
    /// terrain).
    Wet,
    /// The blended mesh's `@group(3)` reflection bindings and `ProbeList` (mesh, terrain).
    BlendEnv,
    /// The physical atmosphere's constants, table mappings and sky march, binding-free
    /// (sky_atmosphere, the `atmosphere_lut.wgsl` compute).
    Atmosphere,
    /// The cloud march's density, lighting and jitter helpers, binding-free (sky_cloud_march).
    CloudMarch,
    /// The slab sky's `@group(0..2)` bindings, march and the pieces around it (sky_cloud_march,
    /// sky_cloud_layer).
    SlabSky,
    /// The depth buffer's far end and order, binding-free (the sky shaders).
    Depth,
    /// The star field and the nebula as functions of the view direction, binding-free; composed
    /// after `Clouds`, for its hash (the sky shaders).
    StarField,
    /// The far field of a sky: the stars and nebula under the sky bodies. Reads the `sky` uniform of
    /// the shader it is composed into (the sky shaders).
    SkyBody,
    /// The sky-view table's mapping and the sky and haze read from it, binding-free (composite, the
    /// sky shaders, the `atmosphere_lut.wgsl` compute).
    SkyView,
}

impl Snippet {
    /// Every snippet.
    pub(crate) const ALL: [Snippet; 48] = [
        Snippet::Camera,
        Snippet::ClusterGrid,
        Snippet::Probes,
        Snippet::Lights,
        Snippet::FullscreenVs,
        Snippet::Bayer,
        Snippet::Medium,
        Snippet::SkyGradient,
        Snippet::Clouds,
        Snippet::GiRays,
        Snippet::Skin,
        Snippet::Hdr,
        Snippet::Lobe,
        Snippet::Dfg,
        Snippet::SpecularIbl,
        Snippet::GiProbe,
        Snippet::ShadowBindings,
        Snippet::MeshShading,
        Snippet::MeshMaterial,
        Snippet::Footprint,
        Snippet::Ssr,
        Snippet::Srgb,
        Snippet::OutputEncode,
        Snippet::PaintFalloff,
        Snippet::Glyph,
        Snippet::RoundedBox,
        Snippet::Decal,
        Snippet::BillboardLight,
        Snippet::BillboardShadowed,
        Snippet::ViewRay,
        Snippet::TransparentLayer,
        Snippet::Quad,
        Snippet::Math,
        Snippet::SoftFalloff,
        Snippet::WorldFromDepth,
        Snippet::RainOcclusion,
        Snippet::RainRipple,
        Snippet::Terrain,
        Snippet::Wet,
        Snippet::BlendEnv,
        Snippet::TerrainFar,
        Snippet::Atmosphere,
        Snippet::CloudMarch,
        Snippet::SlabSky,
        Snippet::Depth,
        Snippet::StarField,
        Snippet::SkyBody,
        Snippet::SkyView,
    ];

    /// The snippet's file name under `shaders/snippets/`; its reload key is `snippets/<file name>`.
    pub(crate) fn file_name(self) -> &'static str {
        match self {
            Snippet::Camera => "camera.wgsl",
            Snippet::ClusterGrid => "cluster_grid.wgsl",
            Snippet::Probes => "probes.wgsl",
            Snippet::Lights => "lights.wgsl",
            Snippet::FullscreenVs => "fullscreen_vs.wgsl",
            Snippet::Bayer => "bayer.wgsl",
            Snippet::Medium => "medium.wgsl",
            Snippet::SkyGradient => "sky_gradient.wgsl",
            Snippet::Clouds => "clouds.wgsl",
            Snippet::GiRays => "gi_rays.wgsl",
            Snippet::Skin => "skin.wgsl",
            Snippet::Hdr => "hdr.wgsl",
            Snippet::Lobe => "lobe.wgsl",
            Snippet::Dfg => "dfg.wgsl",
            Snippet::SpecularIbl => "specular_ibl.wgsl",
            Snippet::GiProbe => "gi_probe.wgsl",
            Snippet::ShadowBindings => "shadow_bindings.wgsl",
            Snippet::MeshShading => "mesh_shading.wgsl",
            Snippet::MeshMaterial => "mesh_material.wgsl",
            Snippet::Footprint => "footprint.wgsl",
            Snippet::Ssr => "ssr.wgsl",
            Snippet::Srgb => "srgb.wgsl",
            Snippet::OutputEncode => "output_encode.wgsl",
            Snippet::PaintFalloff => "paint_falloff.wgsl",
            Snippet::Glyph => "glyph.wgsl",
            Snippet::RoundedBox => "rounded_box.wgsl",
            Snippet::Decal => "decal.wgsl",
            Snippet::BillboardLight => "billboard_light.wgsl",
            Snippet::BillboardShadowed => "billboard_shadowed.wgsl",
            Snippet::ViewRay => "view_ray.wgsl",
            Snippet::TransparentLayer => "transparent_layer.wgsl",
            Snippet::Quad => "quad.wgsl",
            Snippet::Math => "math.wgsl",
            Snippet::SoftFalloff => "soft_falloff.wgsl",
            Snippet::WorldFromDepth => "world_from_depth.wgsl",
            Snippet::RainOcclusion => "rain_occlusion.wgsl",
            Snippet::RainRipple => "rain_ripple.wgsl",
            Snippet::Terrain => "terrain.wgsl",
            Snippet::TerrainFar => "terrain_far.wgsl",
            Snippet::Wet => "wet.wgsl",
            Snippet::BlendEnv => "blend_env.wgsl",
            Snippet::Atmosphere => "atmosphere.wgsl",
            Snippet::CloudMarch => "cloud_march.wgsl",
            Snippet::SlabSky => "slab_sky.wgsl",
            Snippet::Depth => "depth.wgsl",
            Snippet::StarField => "star_field.wgsl",
            Snippet::SkyBody => "sky_body.wgsl",
            Snippet::SkyView => "sky_view.wgsl",
        }
    }

    /// The compiled-in snippet source (`include_str!`).
    pub(crate) fn builtin_source(self) -> &'static str {
        match self {
            Snippet::Camera => include_str!("shaders/snippets/camera.wgsl"),
            Snippet::ClusterGrid => include_str!("shaders/snippets/cluster_grid.wgsl"),
            Snippet::Probes => include_str!("shaders/snippets/probes.wgsl"),
            Snippet::Lights => include_str!("shaders/snippets/lights.wgsl"),
            Snippet::FullscreenVs => include_str!("shaders/snippets/fullscreen_vs.wgsl"),
            Snippet::Bayer => include_str!("shaders/snippets/bayer.wgsl"),
            Snippet::Medium => include_str!("shaders/snippets/medium.wgsl"),
            Snippet::SkyGradient => include_str!("shaders/snippets/sky_gradient.wgsl"),
            Snippet::Clouds => include_str!("shaders/snippets/clouds.wgsl"),
            Snippet::GiRays => include_str!("shaders/snippets/gi_rays.wgsl"),
            Snippet::Skin => include_str!("shaders/snippets/skin.wgsl"),
            Snippet::Hdr => include_str!("shaders/snippets/hdr.wgsl"),
            Snippet::Lobe => include_str!("shaders/snippets/lobe.wgsl"),
            Snippet::Dfg => include_str!("shaders/snippets/dfg.wgsl"),
            Snippet::SpecularIbl => include_str!("shaders/snippets/specular_ibl.wgsl"),
            Snippet::GiProbe => include_str!("shaders/snippets/gi_probe.wgsl"),
            Snippet::ShadowBindings => include_str!("shaders/snippets/shadow_bindings.wgsl"),
            Snippet::MeshShading => include_str!("shaders/snippets/mesh_shading.wgsl"),
            Snippet::MeshMaterial => include_str!("shaders/snippets/mesh_material.wgsl"),
            Snippet::Footprint => include_str!("shaders/snippets/footprint.wgsl"),
            Snippet::Ssr => include_str!("shaders/snippets/ssr.wgsl"),
            Snippet::Srgb => include_str!("shaders/snippets/srgb.wgsl"),
            Snippet::OutputEncode => include_str!("shaders/snippets/output_encode.wgsl"),
            Snippet::PaintFalloff => include_str!("shaders/snippets/paint_falloff.wgsl"),
            Snippet::Glyph => include_str!("shaders/snippets/glyph.wgsl"),
            Snippet::RoundedBox => include_str!("shaders/snippets/rounded_box.wgsl"),
            Snippet::Decal => include_str!("shaders/snippets/decal.wgsl"),
            Snippet::BillboardLight => include_str!("shaders/snippets/billboard_light.wgsl"),
            Snippet::BillboardShadowed => include_str!("shaders/snippets/billboard_shadowed.wgsl"),
            Snippet::ViewRay => include_str!("shaders/snippets/view_ray.wgsl"),
            Snippet::TransparentLayer => {
                include_str!("shaders/snippets/transparent_layer.wgsl")
            }
            Snippet::Quad => include_str!("shaders/snippets/quad.wgsl"),
            Snippet::Math => include_str!("shaders/snippets/math.wgsl"),
            Snippet::SoftFalloff => include_str!("shaders/snippets/soft_falloff.wgsl"),
            Snippet::WorldFromDepth => include_str!("shaders/snippets/world_from_depth.wgsl"),
            Snippet::RainOcclusion => include_str!("shaders/snippets/rain_occlusion.wgsl"),
            Snippet::RainRipple => include_str!("shaders/snippets/rain_ripple.wgsl"),
            Snippet::Terrain => include_str!("shaders/snippets/terrain.wgsl"),
            Snippet::TerrainFar => include_str!("shaders/snippets/terrain_far.wgsl"),
            Snippet::Wet => include_str!("shaders/snippets/wet.wgsl"),
            Snippet::BlendEnv => include_str!("shaders/snippets/blend_env.wgsl"),
            Snippet::Atmosphere => include_str!("shaders/snippets/atmosphere.wgsl"),
            Snippet::CloudMarch => include_str!("shaders/snippets/cloud_march.wgsl"),
            Snippet::SlabSky => include_str!("shaders/snippets/slab_sky.wgsl"),
            Snippet::Depth => include_str!("shaders/snippets/depth.wgsl"),
            Snippet::StarField => include_str!("shaders/snippets/star_field.wgsl"),
            Snippet::SkyBody => include_str!("shaders/snippets/sky_body.wgsl"),
            Snippet::SkyView => include_str!("shaders/snippets/sky_view.wgsl"),
        }
    }
}

/// The compiled-in composed source for `id`'s pipeline — its shared snippets (builtins) then its body,
/// joined by `\n`. The no-overlay case of [`Renderer::compose`], used to build every pipeline in
/// [`Renderer::new`] before any reload.
fn builtin_composed(id: ShaderId) -> String {
    compose_builtin(id.snippets(), id.body_source())
}

/// The one join of a shader's composition: the snippets' compiled-in sources then `body`, joined by
/// `\n`. Render and compute shaders both compose through it.
pub(crate) fn compose_builtin(snippets: &[Snippet], body: &str) -> String {
    let mut parts: Vec<&str> = snippets.iter().map(|s| s.builtin_source()).collect();
    parts.push(body);
    parts.join("\n")
}

/// The default shader directory: where `ludion dev`'s WGSL fast path watches, and the only place a
/// reload path may name a file unless the host chose another (`Engine::enable_shader_reload_from`).
pub const SHADER_SOURCE_DIR: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/src/shaders");

/// One bind group layout per unified WGSL name-set (Plan/shader-bindgen.md decision 13) — *not* one
/// per shader: `mesh` binds five of these and `ui_rect` two. The discriminant indexes [`LAYOUTS`] and
/// [`Layouts`], so a variant and its row must stay in the same order (asserted in [`Layouts::new`]).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum LayoutId {
    Camera,
    /// Mesh and prepass's own group 0: `camera` plus the bone palette — distinct from [`Camera`](LayoutId::Camera)
    /// (which ground-marker, sprite, particle and text keep unchanged) because only mesh and prepass
    /// skin vertices.
    CameraSkin,
    Lights,
    Sun,
    Env,
    MeshMaterial,
    Sky,
    ShadowView,
    SpriteTex,
    ParticleTex,
    Atlas,
    Rect,
    Src,
    BloomDown,
    BloomUp,
    LensDown,
    LensUp,
    Threshold,
    Composite,
    Resolve,
    Upscale,
    Ssao,
    Shafts,
    MediumScatter,
    MediumScatterBlur,
    DofCoc,
    Dof,
    BoxBlur,
    Ui,
    DebugLine,
    Reflections,
    SsrBlend,
    HizSeed,
    HizReduce,
    SsrColor,
    SsrTrace,
    SsrDebug,
    ProbeFace,
    ProbeDebug,
    Projector,
    LocalShadowDebug,
    ExposureMeterDebug,
    /// The projector's group 1: the decal batch's base-colour map and its sampler.
    ProjectorMap,
    /// The receiver-id pass's group 1: `scene_depth`, the draw's mesh indices and its base offset.
    DecalReceiver,
    /// The lit decal pass's group 4: the depth, the receiver surface and ids, the decals, and a
    /// batch's three maps with their samplers.
    DecalLit,
    SurfaceRibbon,
    /// The SMAA edge pass: the composite, its sampler and the render-extent metrics.
    SmaaEdges,
    /// The SMAA weight pass: the edges and the two lookup tables.
    SmaaWeights,
    /// The SMAA blend pass: the composite and the weights.
    SmaaBlend,
    /// The painterly structure tensor: the composite, its sampler and the render-extent metrics.
    PaintTensor,
    /// The painterly filter: the composite, the tensor and the scene depth.
    PaintFilter,
    PaintDown,
    /// The reduced painterly blend: the composite, the filtered copy and the scene depth.
    PaintBlend,
    /// The medium march's group 1: the four baked GI volumes.
    MediumScatterGi,
    /// The ground-marker pass's group 1: the clipped markers' visibility profiles.
    GroundMarkerProfiles,
    /// The rain pass's group 2: the lattice parameters.
    Rain,
    /// The mesh pipelines' group 3: [`Env`](LayoutId::Env) plus the rain-occlusion map the wetness reads.
    /// The lit decal pass keeps `Env`: it already fills the fragment stage's sampled-texture limit.
    EnvWet,
    /// The screen-effect pass: the layer it filters, a sampler and the effect's parameters.
    ScreenEffect,
    /// The terrain pipelines' group 4: the grid's parameters, heights, normals, layer weights, layer
    /// map arrays and their samplers.
    Terrain,
    /// [`Terrain`](LayoutId::Terrain) without the far ring's bindings, which the casters never read.
    TerrainShadow,
    /// The terrain's receiver-id draw: the scene depth it tests against.
    TerrainReceiver,
    /// The moving meshes' velocity redraw: the receiver-id group plus the per-mesh motions.
    Velocity,
    /// The camera's velocity: `scene_depth` and the reprojection.
    VelocityCamera,
    /// The motion-blur gather.
    MotionBlur,
    MotionMax,
    /// The physical sky's group 1: the atmosphere's two tables and their sampler.
    AtmosphereLuts,
    /// The slab march's group 2: its parameters, noise textures, ambient table and sampler.
    CloudSlab,
    /// The cloud march's group 3: the opaque depth and the pass's extent.
    CloudDepth,
    /// The cloud march's composite, group 3: the march and its sampler.
    CloudLayer,
}

/// The number of bind group layouts — the length of [`LAYOUTS`] and of [`Layouts`].
const LAYOUT_COUNT: usize = 69;

/// One row of the layout registry: a [`LayoutId`] and the generated constructor that builds it.
struct LayoutDesc {
    /// The layout this row describes; must equal its index in [`LAYOUTS`].
    id: LayoutId,
    create: fn(&wgpu::Device) -> wgpu::BindGroupLayout,
}

/// The layout registry, indexed by [`LayoutId`]. Adding a layout is a variant plus a row. The four
/// structurally-identical texture+sampler layouts (`sprite`/`atlas`/`rect`/`src`) stay distinct by
/// the WGSL resource names that name them.
const LAYOUTS: [LayoutDesc; LAYOUT_COUNT] = [
    LayoutDesc {
        id: LayoutId::Camera,
        create: shader_gen::create_camera_bgl,
    },
    LayoutDesc {
        id: LayoutId::CameraSkin,
        create: shader_gen::create_camera_bone_palette_bgl,
    },
    LayoutDesc {
        id: LayoutId::Lights,
        create: shader_gen::create_lights_light_list_cluster_table_cluster_lights_bgl,
    },
    LayoutDesc {
        id: LayoutId::Sun,
        create: shader_gen::create_sun_shadow_tex_shadow_samp_local_shadow_tex_local_views_light_shadow_bgl,
    },
    LayoutDesc {
        id: LayoutId::Env,
        create: shader_gen::create_irradiance_tex_env_brdf_lut_env_samp_env_ao_tex_gi_tex_gi_bounce_r_gi_bounce_g_gi_bounce_b_gi_dyn_tex_gi_dyn_l1_tex_bgl,
    },
    LayoutDesc {
        id: LayoutId::MeshMaterial,
        create: shader_gen::create_base_color_tex_metallic_roughness_tex_normal_tex_occlusion_tex_emissive_tex_material_samp_material_bgl,
    },
    LayoutDesc {
        id: LayoutId::Sky,
        create: shader_gen::create_sky_bgl,
    },
    LayoutDesc {
        id: LayoutId::ShadowView,
        create: shader_gen::create_shadow_view_bone_palette_bgl,
    },
    LayoutDesc {
        id: LayoutId::SpriteTex,
        create: shader_gen::create_sprite_tex_sprite_sampler_bgl,
    },
    LayoutDesc {
        id: LayoutId::ParticleTex,
        create: shader_gen::create_particle_tex_particle_sampler_particle_depth_particle_view_bgl,
    },
    LayoutDesc {
        id: LayoutId::Atlas,
        create: shader_gen::create_atlas_tex_atlas_sampler_bgl,
    },
    LayoutDesc {
        id: LayoutId::Rect,
        create: shader_gen::create_rect_tex_rect_sampler_bgl,
    },
    LayoutDesc {
        id: LayoutId::Src,
        create: shader_gen::create_src_tex_src_sampler_bgl,
    },
    LayoutDesc {
        id: LayoutId::BloomDown,
        create: shader_gen::create_down_src_down_samp_down_params_bgl,
    },
    LayoutDesc {
        id: LayoutId::BloomUp,
        create: shader_gen::create_up_coarse_up_fine_up_samp_up_params_bgl,
    },
    LayoutDesc {
        id: LayoutId::LensDown,
        create: shader_gen::create_lens_down_src_lens_down_samp_lens_down_params_bgl,
    },
    LayoutDesc {
        id: LayoutId::LensUp,
        create: shader_gen::create_lens_up_coarse_lens_up_fine_lens_up_samp_lens_up_params_bgl,
    },
    LayoutDesc {
        id: LayoutId::Threshold,
        create: shader_gen::create_src_tex_src_sampler_bloom_bgl,
    },
    LayoutDesc {
        id: LayoutId::Composite,
        create:
            shader_gen::create_scene_tex_bloom_tex_scene_depth_tex_shafts_tex_dof_tex_transparent_depth_tex_medium_scatter_tex_scene_medium_tex_silhouette_mask_tex_silhouette_depth_tex_lens_tex_lut_tex_exposure_tex_sky_view_tex_samp_composite_bgl,
    },
    LayoutDesc {
        id: LayoutId::Resolve,
        create: shader_gen::create_resolve_src_resolve_samp_resolve_params_bgl,
    },
    LayoutDesc {
        id: LayoutId::Upscale,
        create: shader_gen::create_upscale_src_upscale_samp_upscale_params_bgl,
    },
    LayoutDesc {
        id: LayoutId::Ssao,
        create: shader_gen::create_ssao_depth_ssao_normal_ssao_samp_ssao_bgl,
    },
    LayoutDesc {
        id: LayoutId::Shafts,
        create: shader_gen::create_shafts_depth_shafts_shadow_shafts_layer_shafts_samp_shafts_bgl,
    },
    LayoutDesc {
        id: LayoutId::MediumScatter,
        create: shader_gen::create_scatter_depth_scatter_layer_scatter_atlas_scatter_dyn_scatter_samp_scatter_bgl,
    },
    LayoutDesc {
        id: LayoutId::MediumScatterBlur,
        create: shader_gen::create_scatter_blur_src_scatter_blur_samp_scatter_blur_params_bgl,
    },
    LayoutDesc {
        id: LayoutId::DofCoc,
        create: shader_gen::create_coc_scene_coc_depth_coc_layer_coc_samp_coc_params_bgl,
    },
    LayoutDesc {
        id: LayoutId::Dof,
        create: shader_gen::create_dof_src_dof_samp_dof_params_bgl,
    },
    LayoutDesc {
        id: LayoutId::BoxBlur,
        create: shader_gen::create_box_src_box_samp_box_params_bgl,
    },
    LayoutDesc {
        id: LayoutId::Ui,
        create: shader_gen::create_ui_bgl,
    },
    LayoutDesc {
        id: LayoutId::DebugLine,
        create: shader_gen::create_debug_depth_debug_view_bgl,
    },
    LayoutDesc {
        id: LayoutId::Reflections,
        create: shader_gen::create_refl_normal_refl_specular_refl_depth_refl_sky_cube_refl_brdf_lut_refl_gi_refl_samp_reflections_refl_probe_cubes_probe_list_probe_mask_probe_live_refl_probe_emissive_refl_probe_sunlight_bgl,
    },
    LayoutDesc {
        id: LayoutId::SsrBlend,
        create: shader_gen::create_blend_fill_blend_normal_blend_specular_blend_depth_blend_trace_blend_brdf_lut_blend_samp_blend_params_bgl,
    },
    LayoutDesc {
        id: LayoutId::HizSeed,
        create: shader_gen::create_hiz_depth_hiz_samp_hiz_params_bgl,
    },
    LayoutDesc {
        id: LayoutId::HizReduce,
        create: shader_gen::create_hiz_src_hiz_samp_hiz_params_bgl,
    },
    LayoutDesc {
        id: LayoutId::SsrColor,
        create: shader_gen::create_ssr_src_ssr_samp_ssr_color_params_bgl,
    },
    LayoutDesc {
        id: LayoutId::SsrTrace,
        create: shader_gen::create_trace_hiz_trace_color_trace_normal_trace_depth_trace_samp_trace_params_bgl,
    },
    LayoutDesc {
        id: LayoutId::SsrDebug,
        create: shader_gen::create_dbg_trace_dbg_samp_dbg_params_bgl,
    },
    LayoutDesc {
        id: LayoutId::ProbeFace,
        create: shader_gen::create_face_scene_face_depth_face_emissive_face_samp_face_params_bgl,
    },
    LayoutDesc {
        id: LayoutId::ProbeDebug,
        create: shader_gen::create_pdbg_normal_pdbg_depth_pdbg_probe_list_probe_mask_bgl,
    },
    LayoutDesc {
        id: LayoutId::Projector,
        create: shader_gen::create_proj_depth_proj_normal_proj_occlusion_proj_params_projectors_proj_receivers_proj_decals_proj_receiver_ids_proj_scene_normal_bgl,
    },
    LayoutDesc {
        id: LayoutId::LocalShadowDebug,
        create: shader_gen::create_lsdbg_atlas_lsdbg_bgl,
    },
    LayoutDesc {
        id: LayoutId::ExposureMeterDebug,
        create: shader_gen::create_emd_scene_emd_table_emd_samp_emd_bgl,
    },
    LayoutDesc {
        id: LayoutId::ProjectorMap,
        create: shader_gen::create_proj_map_proj_map_samp_bgl,
    },
    LayoutDesc {
        id: LayoutId::DecalReceiver,
        create: shader_gen::create_recv_depth_recv_ids_recv_draw_recv_instances_bgl,
    },
    LayoutDesc {
        id: LayoutId::DecalLit,
        create: shader_gen::create_lit_depth_lit_surface_lit_receivers_lit_params_lit_decals_lit_receiver_ids_lit_base_map_lit_base_samp_lit_normal_map_lit_normal_samp_lit_mr_map_lit_mr_samp_lit_wet_map_bgl,
    },
    LayoutDesc {
        id: LayoutId::SurfaceRibbon,
        create: shader_gen::create_ribbon_depth_ribbon_surface_ribbon_params_ribbon_frames_ribbon_samples_bgl,
    },
    LayoutDesc {
        id: LayoutId::SmaaEdges,
        create: shader_gen::create_smaa_edges_src_smaa_edges_samp_smaa_edges_params_bgl,
    },
    LayoutDesc {
        id: LayoutId::SmaaWeights,
        create: shader_gen::create_smaa_weights_edges_smaa_area_tex_smaa_search_tex_smaa_weights_samp_smaa_weights_params_bgl,
    },
    LayoutDesc {
        id: LayoutId::SmaaBlend,
        create: shader_gen::create_smaa_blend_src_smaa_blend_weights_smaa_blend_samp_smaa_blend_params_bgl,
    },
    LayoutDesc {
        id: LayoutId::PaintTensor,
        create: shader_gen::create_paint_tensor_src_paint_tensor_samp_paint_tensor_params_bgl,
    },
    LayoutDesc {
        id: LayoutId::PaintFilter,
        create: shader_gen::create_paint_src_paint_structure_paint_depth_paint_samp_paint_params_bgl,
    },
    LayoutDesc {
        id: LayoutId::PaintDown,
        create: shader_gen::create_paint_down_src_paint_down_samp_paint_down_params_bgl,
    },
    LayoutDesc {
        id: LayoutId::PaintBlend,
        create: shader_gen::create_paint_blend_src_paint_blend_filtered_paint_blend_depth_paint_blend_samp_paint_blend_params_bgl,
    },
    LayoutDesc {
        id: LayoutId::MediumScatterGi,
        create: shader_gen::create_scatter_gi_scatter_gi_r_scatter_gi_g_scatter_gi_b_bgl,
    },
    LayoutDesc {
        id: LayoutId::GroundMarkerProfiles,
        create: shader_gen::create_profiles_bgl,
    },
    LayoutDesc {
        id: LayoutId::Rain,
        create: shader_gen::create_rain_rain_occlusion_bgl,
    },
    LayoutDesc {
        id: LayoutId::EnvWet,
        create: shader_gen::create_irradiance_tex_env_brdf_lut_env_samp_env_ao_tex_gi_tex_gi_bounce_r_gi_bounce_g_gi_bounce_b_gi_dyn_tex_wet_map_blend_sky_cube_blend_probe_cubes_blend_probe_emissive_blend_probe_live_blend_probe_list_blend_probe_mask_gi_dyn_l1_tex_blend_probe_sunlight_bgl,
    },
    LayoutDesc {
        id: LayoutId::ScreenEffect,
        create: shader_gen::create_screen_fx_src_screen_fx_samp_screen_fx_params_bgl,
    },
    LayoutDesc {
        id: LayoutId::Terrain,
        create: shader_gen::create_terrain_terrain_height_terrain_normal_terrain_sampler_terrain_weights_a_terrain_weights_b_terrain_albedo_terrain_surface_terrain_layer_sampler_terrain_far_terrain_far_height_terrain_far_normal_terrain_far_weights_a_terrain_far_weights_b_bgl,
    },
    LayoutDesc {
        id: LayoutId::TerrainShadow,
        create: shader_gen::create_terrain_terrain_height_terrain_normal_terrain_sampler_terrain_weights_a_terrain_weights_b_terrain_albedo_terrain_surface_terrain_layer_sampler_bgl,
    },
    LayoutDesc {
        id: LayoutId::TerrainReceiver,
        create: shader_gen::create_recv_depth_bgl,
    },
    LayoutDesc {
        id: LayoutId::Velocity,
        create: shader_gen::create_recv_depth_recv_ids_recv_draw_recv_instances_recv_motions_bgl,
    },
    LayoutDesc {
        id: LayoutId::VelocityCamera,
        create: shader_gen::create_vel_camera_depth_vel_camera_bgl,
    },
    LayoutDesc {
        id: LayoutId::MotionBlur,
        create: shader_gen::create_motion_scene_motion_velocity_motion_depth_motion_neighbourhood_motion_samp_motion_params_bgl,
    },
    LayoutDesc {
        id: LayoutId::MotionMax,
        create: shader_gen::create_max_source_max_samp_max_params_bgl,
    },
    LayoutDesc {
        id: LayoutId::AtmosphereLuts,
        create: shader_gen::create_atmosphere_t_lut_atmosphere_sky_view_atmosphere_samp_bgl,
    },
    LayoutDesc {
        id: LayoutId::CloudSlab,
        create: shader_gen::create_slab_slab_coverage_slab_detail_slab_ambient_slab_samp_bgl,
    },
    LayoutDesc {
        id: LayoutId::CloudDepth,
        create: shader_gen::create_cloud_depth_cloud_tier_bgl,
    },
    LayoutDesc {
        id: LayoutId::CloudLayer,
        create: shader_gen::create_cloud_layer_cloud_layer_samp_bgl,
    },
];

/// Every bind group layout, built once and indexed by [`LayoutId`].
struct Layouts([wgpu::BindGroupLayout; LAYOUT_COUNT]);

impl Layouts {
    fn new(device: &wgpu::Device) -> Layouts {
        Layouts(std::array::from_fn(|slot| {
            let desc = &LAYOUTS[slot];
            assert_eq!(
                desc.id as usize, slot,
                "the layout registry must be ordered by LayoutId — `get` indexes by discriminant",
            );
            (desc.create)(device)
        }))
    }

    fn get(&self, id: LayoutId) -> &wgpu::BindGroupLayout {
        &self.0[id as usize]
    }
}

/// One shader's pipelines; the mesh-geometry shaders also carry a winding-reversed twin.
struct ShaderPipelines {
    main: wgpu::RenderPipeline,
    /// A mesh-geometry shader's four cull variants, indexed by [`MeshVariant::index`] (`main` is the
    /// first).
    variants: Option<[wgpu::RenderPipeline; 4]>,
    /// The mesh shader's scene-pass twins compiled with `VIEWMODEL` true, the gun's.
    viewmodel: Option<SceneTwins>,
    /// The mesh shader's scene-pass twins for the `sun_cascades` debug view, built on first use.
    cascade_view: Option<CascadeViewTwins>,
    /// The reflections shader's twin that also writes `refl_fill` (entry `fs_split`).
    split: Option<wgpu::RenderPipeline>,
    /// The UI text shader's twin for soft shadow quads (entry `fs_soft_shadow`).
    soft_shadow: Option<wgpu::RenderPipeline>,
    /// The mesh shader's medium-mask variants, by [`MeshVariant::index`], with the fourth, `scene_medium`
    /// target (entry `fs_medium`).
    medium: Option<[wgpu::RenderPipeline; 4]>,
    /// The mesh shader's probe-capture variants, by [`MeshVariant::index`], with the fourth, emissive
    /// target (entry `fs_capture`).
    capture: Option<[wgpu::RenderPipeline; 4]>,
    /// The projector shader's decal twins `[multiply, add]` (entry `vs_decal`/`fs_decal`).
    decal: Option<[wgpu::RenderPipeline; 2]>,
    /// The lit decal shader's pipelines, in the order of [`LitDraw`].
    lit: Option<Vec<wgpu::RenderPipeline>>,
    /// The composite's `Rgba16Float` twin, which writes the SMAA input in place of the LDR output
    /// (see [`ShaderPipelines::for_target`]).
    hdr: Option<wgpu::RenderPipeline>,
    /// The sprite, particle and text shaders' twin that draws into the `Rg16Float` transparent layer
    /// (entries `fs_depth`, and `vs_depth` where the vertex stage differs).
    transparent_depth: Option<wgpu::RenderPipeline>,
    /// [`transparent_depth`](ShaderPipelines::transparent_depth)'s `Rgba16Float` twin, which also writes the
    /// weighted medium scale to blue; drawn only when the layer carries it.
    transparent_medium: Option<wgpu::RenderPipeline>,
    /// The particle shader's textured and soft variants of `main` and both layer twins (which are
    /// the plain variant).
    particle: Option<ParticleVariants>,
    /// The terrain scene and prepass shaders' far-ring twins.
    terrain_far: Option<terrain_draw::TerrainFarPipelines>,
}

impl ShaderPipelines {
    /// The pipeline for a fullscreen pass writing `format`: the half-float twin when the shader has
    /// one and the target is half-float, else `main` (a shader without a twin builds for the one
    /// format it writes).
    fn for_target(&self, format: ludion_render_graph::TextureFormat) -> &wgpu::RenderPipeline {
        match &self.hdr {
            Some(hdr) if format == ludion_render_graph::TextureFormat::Rgba16Float => hdr,
            _ => &self.main,
        }
    }
}

/// Builds the pipelines shader `id` feeds, from `src` and the layouts its registry row names. The
/// single construction point both `Renderer::new` (compiled-in source) and [`Renderer::reload_shader`]
/// (reloaded source) route through, so a reload rebuilds exactly what the initial build built.
///
/// The match is the genuinely per-shader half — vertex buffers, blend state, depth policy, color
/// target. Everything uniform across shaders (which layouts, in which group order) is the registry
/// row.
fn build_pipeline(
    device: &wgpu::Device,
    id: ShaderId,
    src: &str,
    layouts: &Layouts,
) -> ShaderPipelines {
    let label = id.label();
    let bind_group_layouts: Vec<Option<&wgpu::BindGroupLayout>> = id
        .desc()
        .layouts
        .iter()
        .map(|&layout| layout.map(|layout| layouts.get(layout)))
        .collect();
    let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some(label),
        bind_group_layouts: &bind_group_layouts,
        immediate_size: 0,
    });
    let twinned = |build: fn(
        &wgpu::Device,
        &str,
        &wgpu::ShaderModule,
        &wgpu::PipelineLayout,
        MeshVariant,
    ) -> wgpu::RenderPipeline,
                   shader: &wgpu::ShaderModule| {
        let variants =
            MeshVariant::ALL.map(|variant| build(device, label, shader, &layout, variant));
        ShaderPipelines {
            main: variants[0].clone(),
            variants: Some(variants),
            viewmodel: None,
            cascade_view: None,
            soft_shadow: None,
            split: None,
            capture: None,
            medium: None,
            decal: None,
            lit: None,
            hdr: None,
            transparent_depth: None,
            transparent_medium: None,
            terrain_far: None,
            particle: None,
        }
    };
    let main = match id {
        ShaderId::Mesh => {
            let shader = module(device, label, src);
            return ShaderPipelines {
                viewmodel: Some(SceneTwins::viewmodel(device, label, &shader, &layout)),
                cascade_view: Some(CascadeViewTwins::new(label, &shader, &layout)),
                capture: Some(MeshVariant::ALL.map(|variant| {
                    build_mesh_capture_pipeline(device, label, &shader, &layout, variant)
                })),
                medium: Some(MeshVariant::ALL.map(|variant| {
                    build_mesh_medium_pipeline(device, label, &shader, &layout, variant)
                })),
                ..twinned(build_mesh_pipeline, &shader)
            };
        }
        ShaderId::Shadow => {
            return twinned(build_shadow_pipeline, &module(device, label, src));
        }
        ShaderId::ShadowCutout => {
            return twinned(build_shadow_cutout_pipeline, &module(device, label, src));
        }
        ShaderId::Prepass => {
            return twinned(build_prepass_pipeline, &module(device, label, src));
        }
        ShaderId::SilhouetteMask => {
            return twinned(build_silhouette_mask_pipeline, &module(device, label, src));
        }
        ShaderId::DecalReceiver => {
            return twinned(build_decal_receiver_pipeline, &module(device, label, src));
        }
        ShaderId::Velocity => {
            return twinned(build_velocity_pipeline, &module(device, label, src));
        }
        ShaderId::VelocityCamera => build_fullscreen_pipeline(
            device,
            label,
            src,
            &layout,
            wgpu::TextureFormat::Rg16Float,
            None,
        ),
        ShaderId::Terrain => {
            return terrain_draw::terrain_pipelines(device, label, src, &layout);
        }
        ShaderId::TerrainPrepass => {
            return terrain_draw::build_terrain_prepass_pipeline(device, label, src, &layout);
        }
        ShaderId::TerrainShadow => {
            terrain_draw::build_terrain_shadow_pipeline(device, label, src, &layout)
        }
        ShaderId::TerrainReceiver => {
            return terrain_draw::build_terrain_receiver_pipeline(device, label, src, &layout);
        }
        ShaderId::Sky | ShaderId::SkyAtmosphere | ShaderId::SkyCloudLayer => {
            build_sky_pipeline(device, label, src, &layout)
        }
        ShaderId::GroundMarker => build_ground_marker_pipeline(device, label, src, &layout),
        ShaderId::Sprite => build_sprite_pipeline(device, label, src, &layout),
        ShaderId::Particle => {
            build_particle_pipeline(device, label, src, &layout, ParticleVariant::PLAIN)
        }
        ShaderId::Text => build_text_pipeline(device, label, src, &layout),
        ShaderId::Rain => rain::build_rain_pipeline(device, label, src, &layout),
        ShaderId::Trail => build_trail_pipeline(device, label, src, &layout),
        // The AO, shaft and depth-of-field chains work in `Rgba16Float` like the bloom chain: a
        // half-float target keeps their intermediates linear and filterable with no new graph texture
        // format, where the only 8-bit format the graph offers is sRGB-encoded and would be outright
        // wrong for the normals the prepass writes, the HDR colour the DoF chain carries, or the
        // *signed* circle of confusion it packs beside it.
        ShaderId::Ssao
        | ShaderId::Shafts
        | ShaderId::MediumScatter
        | ShaderId::MediumScatterBlur
        | ShaderId::DofCoc
        | ShaderId::Dof
        | ShaderId::BoxBlur
        | ShaderId::SkyCloudMarch
        | ShaderId::Threshold
        | ShaderId::BloomDown
        | ShaderId::BloomUp
        | ShaderId::LensDown
        | ShaderId::LensUp
        | ShaderId::MotionBlur => {
            build_fullscreen_pipeline(device, label, src, &layout, HDR_FORMAT, None)
        }
        ShaderId::MotionMax => build_fullscreen_pipeline(
            device,
            label,
            src,
            &layout,
            wgpu::TextureFormat::Rg16Float,
            None,
        ),
        // The SMAA edge and weight passes write half-float linear transients (the blend writes the
        // LDR output, below).
        ShaderId::SmaaEdges
        | ShaderId::SmaaWeights
        | ShaderId::PaintTensor
        | ShaderId::PaintDown => {
            build_fullscreen_pipeline(device, label, src, &layout, HDR_FORMAT, None)
        }
        // `blit` is the overlay pass's passthrough copy of the composited LDR image, and `resolve`
        // and `upscale` are the two directions of the render scale's resampling; all four write the
        // LDR sRGB output.
        // `Composite`, `SmaaBlend`, `PaintFilter` and `PaintBlend` also carry the half-float twin built
        // below, for the half-float seams.
        ShaderId::Composite
        | ShaderId::Resolve
        | ShaderId::Upscale
        | ShaderId::Blit
        | ShaderId::ScreenEffect
        | ShaderId::SmaaBlend
        | ShaderId::PaintFilter
        | ShaderId::PaintBlend
        | ShaderId::SsrDebug
        | ShaderId::ProbeDebug
        | ShaderId::LocalShadowDebug
        | ShaderId::ExposureMeterDebug => {
            build_fullscreen_pipeline(device, label, src, &layout, OUTPUT_FORMAT, None)
        }
        ShaderId::UiRect => build_ui_rect_pipeline(device, label, src, &layout),
        ShaderId::UiShape => build_ui_shape_pipeline(device, label, src, &layout),
        ShaderId::UiPolygon => build_ui_polygon_pipeline(device, label, src, &layout),
        ShaderId::UiText => {
            return ShaderPipelines {
                main: build_ui_text_pipeline(device, label, src, &layout, "fs_main"),
                variants: None,
                viewmodel: None,
                cascade_view: None,
                split: None,
                soft_shadow: Some(build_ui_text_pipeline(
                    device,
                    label,
                    src,
                    &layout,
                    "fs_soft_shadow",
                )),
                capture: None,
                medium: None,
                decal: None,
                lit: None,
                hdr: None,
                transparent_depth: None,
                transparent_medium: None,
                terrain_far: None,
                particle: None,
            };
        }
        ShaderId::DebugLine => build_debug_line_pipeline(device, label, src, &layout),
        ShaderId::Reflections => {
            return ShaderPipelines {
                main: build_reflections_pipeline(device, label, src, &layout),
                variants: None,
                viewmodel: None,
                cascade_view: None,
                soft_shadow: None,
                split: Some(build_reflections_split_pipeline(
                    device, label, src, &layout,
                )),
                capture: None,
                medium: None,
                decal: None,
                lit: None,
                hdr: None,
                transparent_depth: None,
                transparent_medium: None,
                terrain_far: None,
                particle: None,
            };
        }
        ShaderId::SsrBlend => build_reflections_pipeline(device, label, src, &layout),
        // The Hi-Z pyramid is single-channel 32-bit float: fp16 depth would have 2^-11 spacing
        // near the far plane, where the whole scene lives.
        ShaderId::HizSeed | ShaderId::HizReduce => build_fullscreen_pipeline(
            device,
            label,
            src,
            &layout,
            wgpu::TextureFormat::R32Float,
            None,
        ),
        ShaderId::SsrColor | ShaderId::SsrTrace => {
            build_fullscreen_pipeline(device, label, src, &layout, HDR_FORMAT, None)
        }
        ShaderId::ProbeFace => build_probe_face_pipeline(device, label, src, &layout),
        ShaderId::DecalLit => {
            let lit = build_lit_pipelines(device, label, src, &layout);
            return ShaderPipelines {
                main: lit[0].clone(),
                variants: None,
                viewmodel: None,
                cascade_view: None,
                soft_shadow: None,
                split: None,
                capture: None,
                medium: None,
                decal: None,
                lit: Some(lit.to_vec()),
                hdr: None,
                transparent_depth: None,
                transparent_medium: None,
                terrain_far: None,
                particle: None,
            };
        }
        ShaderId::SurfaceRibbon => {
            let lit = build_ribbon_pipelines(device, label, src, &layout);
            return ShaderPipelines {
                main: lit[0].clone(),
                variants: None,
                viewmodel: None,
                cascade_view: None,
                soft_shadow: None,
                split: None,
                capture: None,
                medium: None,
                decal: None,
                lit: Some(lit.to_vec()),
                hdr: None,
                transparent_depth: None,
                transparent_medium: None,
                terrain_far: None,
                particle: None,
            };
        }
        ShaderId::Projector => {
            return ShaderPipelines {
                main: build_projector_pipeline(device, label, src, &layout),
                variants: None,
                viewmodel: None,
                cascade_view: None,
                soft_shadow: None,
                split: None,
                capture: None,
                medium: None,
                decal: Some(
                    [PROJECTOR_MULTIPLY, PROJECTOR_ADD]
                        .map(|blend| build_decal_pipeline(device, label, src, &layout, blend)),
                ),
                lit: None,
                hdr: None,
                transparent_depth: None,
                transparent_medium: None,
                terrain_far: None,
                particle: None,
            };
        }
    };
    // The composite writes a half-float input instead of the LDR output when the painterly filter or
    // SMAA follows it, the painterly stage does when SMAA follows, and under a resample all of them
    // can write a half-float `ldr`, so each carries a pipeline for both. Reduced, `PaintFilter`
    // always writes half-float.
    let hdr = matches!(
        id,
        ShaderId::Composite | ShaderId::SmaaBlend | ShaderId::PaintFilter | ShaderId::PaintBlend
    )
    .then(|| build_fullscreen_pipeline(device, label, src, &layout, HDR_FORMAT, None));
    ShaderPipelines {
        main,
        variants: None,
        viewmodel: None,
        cascade_view: None,
        soft_shadow: None,
        split: None,
        capture: None,
        medium: None,
        decal: None,
        lit: None,
        hdr,
        transparent_depth: layer_draw(id).map(|draw| {
            build_layer_pipeline(
                device,
                label,
                src,
                &layout,
                draw,
                wgpu::TextureFormat::Rg16Float,
                &[],
            )
        }),
        transparent_medium: layer_draw(id).map(|draw| {
            build_layer_pipeline(
                device,
                label,
                src,
                &layout,
                draw,
                wgpu::TextureFormat::Rgba16Float,
                &[],
            )
        }),
        terrain_far: None,
        particle: matches!(id, ShaderId::Particle)
            .then(|| ParticleVariants::build(device, label, src, &layout)),
    }
}

/// The vertex side of a transparent kind's layer pipelines, `None` for a shader that has none.
fn layer_draw(id: ShaderId) -> Option<LayerDraw<'static>> {
    Some(match id {
        ShaderId::Sprite => LayerDraw {
            vertex_entry: "vs_main",
            buffer: Some(wgpu::VertexBufferLayout {
                array_stride: std::mem::size_of::<SpriteInstanceRaw>() as u64,
                step_mode: wgpu::VertexStepMode::Instance,
                attributes: &SPRITE_INSTANCE_ATTRS,
            }),
            depth_compare: wgpu::CompareFunction::LessEqual,
        },
        ShaderId::Particle => LayerDraw {
            vertex_entry: "vs_depth",
            buffer: Some(wgpu::VertexBufferLayout {
                array_stride: std::mem::size_of::<ParticleInstanceRaw>() as u64,
                step_mode: wgpu::VertexStepMode::Instance,
                attributes: &PARTICLE_INSTANCE_ATTRS,
            }),
            depth_compare: wgpu::CompareFunction::LessEqual,
        },
        ShaderId::Text => LayerDraw {
            vertex_entry: "vs_depth",
            buffer: Some(wgpu::VertexBufferLayout {
                array_stride: std::mem::size_of::<TextVertexRaw>() as u64,
                step_mode: wgpu::VertexStepMode::Vertex,
                attributes: &TEXT_VERTEX_ATTRS,
            }),
            depth_compare: wgpu::CompareFunction::Always,
        },
        ShaderId::Rain => LayerDraw {
            vertex_entry: "vs_depth",
            // The streaks are decoded from the instance index: no vertex data.
            buffer: None,
            depth_compare: wgpu::CompareFunction::LessEqual,
        },
        ShaderId::Trail => LayerDraw {
            vertex_entry: "vs_depth",
            buffer: Some(wgpu::VertexBufferLayout {
                array_stride: std::mem::size_of::<TrailVertexRaw>() as u64,
                step_mode: wgpu::VertexStepMode::Vertex,
                attributes: &TRAIL_VERTEX_ATTRS,
            }),
            depth_compare: wgpu::CompareFunction::LessEqual,
        },
        _ => return None,
    })
}

fn alpha_blend() -> wgpu::BlendState {
    wgpu::BlendState {
        color: wgpu::BlendComponent {
            src_factor: wgpu::BlendFactor::SrcAlpha,
            dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
            operation: wgpu::BlendOperation::Add,
        },
        alpha: wgpu::BlendComponent {
            src_factor: wgpu::BlendFactor::One,
            dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
            operation: wgpu::BlendOperation::Add,
        },
    }
}

/// The premultiplied-alpha blend: `src + dst * (1 - src.a)` on colour and alpha alike.
///
/// The counterpart of [`alpha_blend`] for a shader that has already weighted its colour by its
/// coverage. What it buys beyond symmetry is the additive path: a fragment that reports zero alpha
/// never attenuates the destination, so its weighted colour is simply added — which is why alpha and
/// additive particles need only one pipeline between them.
fn premultiplied_blend() -> wgpu::BlendState {
    let component = wgpu::BlendComponent {
        src_factor: wgpu::BlendFactor::One,
        dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
        operation: wgpu::BlendOperation::Add,
    };
    wgpu::BlendState {
        color: component,
        alpha: component,
    }
}

fn depth_state(write: bool, compare: wgpu::CompareFunction) -> wgpu::DepthStencilState {
    wgpu::DepthStencilState {
        format: DEPTH_FORMAT,
        depth_write_enabled: Some(write),
        depth_compare: Some(compare),
        stencil: wgpu::StencilState::default(),
        bias: wgpu::DepthBiasState::default(),
    }
}

fn module(device: &wgpu::Device, label: &str, src: &str) -> wgpu::ShaderModule {
    device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some(label),
        source: wgpu::ShaderSource::Wgsl(std::borrow::Cow::Borrowed(src)),
    })
}

// The hand-written vertex-buffer attribute layouts. WGSL does not express the packing / two-buffer
// split / step modes (fact in Plan/shader-bindgen.md), so these stay hand-authored — but their
// `(shader_location, format)` lists ARE reflectable, and `vertex_inputs_match_generated_reflection`
// pins each one to the generated `*_VS_MAIN_INPUTS` (out of the WGSL). Edit here AND the WGSL together.

/// Mesh per-vertex attributes (`MeshVertex`: position/normal/color/material+porosity/uv/tangent/weights/bones),
/// locations 0-5 then 18-19 (the macro's sequential offsets are correct because the two skin fields
/// are declared last in `MeshVertex`, right after `tangent`).
const MESH_VERTEX_ATTRS: [wgpu::VertexAttribute; 8] = wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x3, 2 => Float32x4, 3 => Float32x4, 4 => Float32x2, 5 => Float32x4, 18 => Float32x4, 19 => Uint32x4];
/// Mesh per-instance attributes (`MeshInstanceRaw`): model rows 6-9, color 10, material 11,
/// normal-matrix rows 12-15, occlusion-fade lane 16, hit-flash lane 17, rim lane 20, medium lane 21 (`.x` the medium scale, `.y` the cull scatter's slot, `.z` the porosity, `.w` the packed clear coat).
const MESH_INSTANCE_ATTRS: [wgpu::VertexAttribute; 14] = wgpu::vertex_attr_array![6 => Float32x4, 7 => Float32x4, 8 => Float32x4, 9 => Float32x4, 10 => Float32x4, 11 => Float32x4, 12 => Float32x4, 13 => Float32x4, 14 => Float32x4, 15 => Float32x4, 16 => Float32x4, 17 => Float32x4, 20 => Float32x4, 21 => Float32x4];
/// Ground-marker per-instance attributes (`GroundMarkerInstanceRaw`): model columns 0-3, color 4,
/// the rounded-box SDF's `(half_extent, radius, kind)` lane 5, the wedge lane 6, the inner colour 7,
/// the style lanes 8-9, the wedge/ring extra lane 10 and the profile-offset lane 11.
const GROUND_MARKER_INSTANCE_ATTRS: [wgpu::VertexAttribute; 12] = wgpu::vertex_attr_array![0 => Float32x4, 1 => Float32x4, 2 => Float32x4, 3 => Float32x4, 4 => Float32x4, 5 => Float32x4, 6 => Float32x4, 7 => Float32x4, 8 => Float32x4, 9 => Float32x4, 10 => Float32x4, 11 => Float32x4];
/// Sprite per-instance attributes (`SpriteInstanceRaw`: center/right/up/color, then the UV rect, the
/// flags lane, the hit-flash lane, the tiling/scroll lane, and the medium scale), locations 0-8.
const SPRITE_INSTANCE_ATTRS: [wgpu::VertexAttribute; 9] = wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x3, 2 => Float32x3, 3 => Float32x4, 4 => Float32x4, 5 => Uint32, 6 => Float32x4, 7 => Float32x4, 8 => Float32];
/// Particle per-instance attributes (`ParticleInstanceRaw`: center/right/up/color, then the
/// `(size, softness, additive, lit)` lane, the medium scale, the `(streak, shadowed)` motion lane,
/// the sheet cell and the `(textured, soft)` lane), locations 0-8.
const PARTICLE_INSTANCE_ATTRS: [wgpu::VertexAttribute; 9] = wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x3, 2 => Float32x3, 3 => Float32x4, 4 => Float32x4, 5 => Float32, 6 => Float32x4, 7 => Float32x4, 8 => Float32x4];
/// Text per-vertex attributes (`TextVertexRaw`: position/uv/color/sdf), locations 0-3.
const TEXT_VERTEX_ATTRS: [wgpu::VertexAttribute; 4] =
    wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x2, 2 => Float32x4, 3 => Float32];
/// Trail per-vertex attributes (`TrailVertexRaw`: position/color/additive/medium), locations 0-3.
const TRAIL_VERTEX_ATTRS: [wgpu::VertexAttribute; 4] =
    wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x4, 2 => Float32, 3 => Float32];
/// UI-rect per-instance attributes (`UiRectInstanceRaw`: rect/color/uv-sub-rect/clip a, b, r, t/rot),
/// locations 0-7.
/// UI-shape per-instance attributes (`UiShapeInstanceRaw`: rect, three kind rows, fill, stroke colour,
/// clip a, b, r, t, rot), one `Float32x4` each.
const UI_SHAPE_INSTANCE_ATTRS: [wgpu::VertexAttribute; 14] = wgpu::vertex_attr_array![0 => Float32x4, 1 => Float32x4, 2 => Float32x4, 3 => Float32x4, 4 => Float32x4, 5 => Float32x4, 6 => Float32x4, 7 => Float32x4, 8 => Float32x4, 9 => Float32x4, 10 => Float32x4, 11 => Float32x4, 12 => Float32x4, 13 => Float32x4];
const UI_RECT_INSTANCE_ATTRS: [wgpu::VertexAttribute; 8] = wgpu::vertex_attr_array![0 => Float32x4, 1 => Float32x4, 2 => Float32x4, 3 => Float32x4, 4 => Float32x4, 5 => Float32x4, 6 => Float32x4, 7 => Float32x4];
/// Debug-line per-vertex attributes (`DebugLineVertexRaw`: position/color), locations 0-1.
const DEBUG_LINE_VERTEX_ATTRS: [wgpu::VertexAttribute; 2] =
    wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x4];
/// The shadow pass's slope-scaled depth bias: it follows the map's texel size and the surface's
/// grazing angle, so the authored constant bias can stay small. The constant term is left at zero —
/// a `Depth32Float` constant unit is exponent-relative, so it cannot be authored in world units.
const SHADOW_SLOPE_BIAS: f32 = 1.5;
/// Shadow-caster per-vertex attributes: the position (`MeshVertex`'s first field, location 0) plus
/// the skin weights/bones (locations 18-19, hand-built since the macro's sequential offsets assume
/// every field between the declared locations is also declared — `weights`/`bones` are the last two
/// fields but position is the first, so this array cannot be one contiguous macro run). The shadow
/// pipeline reuses the mesh `MeshVertex` buffer; the other per-vertex attributes are simply not
/// declared.
const SHADOW_VERTEX_ATTRS: [wgpu::VertexAttribute; 3] = [
    wgpu::VertexAttribute {
        format: wgpu::VertexFormat::Float32x3,
        offset: 0,
        shader_location: 0,
    },
    wgpu::VertexAttribute {
        format: wgpu::VertexFormat::Float32x4,
        offset: std::mem::offset_of!(MeshVertex, weights) as u64,
        shader_location: 18,
    },
    wgpu::VertexAttribute {
        format: wgpu::VertexFormat::Uint32x4,
        offset: std::mem::offset_of!(MeshVertex, bones) as u64,
        shader_location: 19,
    },
];
/// Shadow-caster per-instance attributes: the model-matrix rows (`MeshInstanceRaw`'s first field,
/// locations 6-9 at offsets 0/16/32/48) plus the bone-palette offset lane (`fade`, location 16,
/// hand-built for the same reason the vertex array is — color/material/normal sit between the model
/// rows and `fade` in `MeshInstanceRaw` but are not declared here). Reuses the mesh instance buffer;
/// `flash` is not declared (the depth-only shadow shader never reads it).
const SHADOW_INSTANCE_ATTRS: [wgpu::VertexAttribute; 5] = [
    wgpu::VertexAttribute {
        format: wgpu::VertexFormat::Float32x4,
        offset: 0,
        shader_location: 6,
    },
    wgpu::VertexAttribute {
        format: wgpu::VertexFormat::Float32x4,
        offset: 16,
        shader_location: 7,
    },
    wgpu::VertexAttribute {
        format: wgpu::VertexFormat::Float32x4,
        offset: 32,
        shader_location: 8,
    },
    wgpu::VertexAttribute {
        format: wgpu::VertexFormat::Float32x4,
        offset: 48,
        shader_location: 9,
    },
    wgpu::VertexAttribute {
        format: wgpu::VertexFormat::Float32x4,
        offset: std::mem::offset_of!(MeshInstanceRaw, fade) as u64,
        shader_location: 16,
    },
];

/// The depth-only sun shadow pipeline: no color target, no fragment stage. Reuses the mesh vertex +
/// instance buffers (reading only position + the model rows), writes depth `Less`, back-face culled
/// like the main mesh pass — the conventional baseline; a small constant shader bias
/// (`Sun.direction.w`) handles acne, with peter-panning kept minimal at the pinned default.
///
/// `variant` picks the winding and the culling ([`mesh_primitive`]).
fn build_shadow_pipeline(
    device: &wgpu::Device,
    label: &str,
    shader: &wgpu::ShaderModule,
    layout: &wgpu::PipelineLayout,
    variant: MeshVariant,
) -> wgpu::RenderPipeline {
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(label),
        layout: Some(layout),
        vertex: wgpu::VertexState {
            module: shader,
            entry_point: Some("vs_main"),
            buffers: &[
                Some(wgpu::VertexBufferLayout {
                    array_stride: std::mem::size_of::<MeshVertex>() as u64,
                    step_mode: wgpu::VertexStepMode::Vertex,
                    attributes: &SHADOW_VERTEX_ATTRS,
                }),
                Some(wgpu::VertexBufferLayout {
                    array_stride: std::mem::size_of::<MeshInstanceRaw>() as u64,
                    step_mode: wgpu::VertexStepMode::Instance,
                    attributes: &SHADOW_INSTANCE_ATTRS,
                }),
            ],
            compilation_options: wgpu::PipelineCompilationOptions::default(),
        },
        // Depth-only: no fragment stage, no color targets.
        fragment: None,
        primitive: mesh_primitive(variant),
        depth_stencil: Some(shadow_depth_state()),
        multisample: wgpu::MultisampleState::default(),
        multiview_mask: None,
        cache: None,
    })
}

/// The depth state both shadow caster pipelines write with, so their bias cannot drift apart.
fn shadow_depth_state() -> wgpu::DepthStencilState {
    wgpu::DepthStencilState {
        bias: wgpu::DepthBiasState {
            constant: 0,
            slope_scale: SHADOW_SLOPE_BIAS,
            clamp: 0.0,
        },
        ..depth_state(true, wgpu::CompareFunction::Less)
    }
}

/// The cutout shadow caster: [`build_shadow_pipeline`]'s depth state with a fragment stage (no
/// colour target) that discards a mask material's holes. It reads the mesh vertex and instance
/// arrays verbatim, as the prepass does.
///
/// `variant` picks the winding and the culling ([`mesh_primitive`]).
fn build_shadow_cutout_pipeline(
    device: &wgpu::Device,
    label: &str,
    shader: &wgpu::ShaderModule,
    layout: &wgpu::PipelineLayout,
    variant: MeshVariant,
) -> wgpu::RenderPipeline {
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(label),
        layout: Some(layout),
        vertex: wgpu::VertexState {
            module: shader,
            entry_point: Some("vs_main"),
            buffers: &[
                Some(wgpu::VertexBufferLayout {
                    array_stride: std::mem::size_of::<MeshVertex>() as u64,
                    step_mode: wgpu::VertexStepMode::Vertex,
                    attributes: &MESH_VERTEX_ATTRS,
                }),
                Some(wgpu::VertexBufferLayout {
                    array_stride: std::mem::size_of::<MeshInstanceRaw>() as u64,
                    step_mode: wgpu::VertexStepMode::Instance,
                    attributes: &MESH_INSTANCE_ATTRS,
                }),
            ],
            compilation_options: wgpu::PipelineCompilationOptions::default(),
        },
        fragment: Some(wgpu::FragmentState {
            module: shader,
            entry_point: Some("fs_main"),
            targets: &[],
            compilation_options: wgpu::PipelineCompilationOptions::default(),
        }),
        primitive: mesh_primitive(variant),
        depth_stencil: Some(shadow_depth_state()),
        multisample: wgpu::MultisampleState::default(),
        multiview_mask: None,
        cache: None,
    })
}

/// The depth+normal prepass pipeline: the mesh pass's geometry drawn into an HDR normal target plus
/// its own depth attachment, with the same `Less` depth write and back-face culling. It reuses the
/// mesh vertex *and* instance attribute arrays verbatim — `prepass.wgsl` declares all twenty
/// locations even though it reads six — because the alternative is a third attribute array with
/// hand-computed byte offsets into the middle of [`MeshInstanceRaw`], which the `vertex_attr_array!`
/// macro cannot express and which nothing would catch if it drifted.
///
/// `variant` picks the winding and the culling ([`mesh_primitive`]).
fn build_prepass_pipeline(
    device: &wgpu::Device,
    label: &str,
    shader: &wgpu::ShaderModule,
    layout: &wgpu::PipelineLayout,
    variant: MeshVariant,
) -> wgpu::RenderPipeline {
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(label),
        layout: Some(layout),
        vertex: wgpu::VertexState {
            module: shader,
            entry_point: Some("vs_main"),
            buffers: &[
                Some(wgpu::VertexBufferLayout {
                    array_stride: std::mem::size_of::<MeshVertex>() as u64,
                    step_mode: wgpu::VertexStepMode::Vertex,
                    attributes: &MESH_VERTEX_ATTRS,
                }),
                Some(wgpu::VertexBufferLayout {
                    array_stride: std::mem::size_of::<MeshInstanceRaw>() as u64,
                    step_mode: wgpu::VertexStepMode::Instance,
                    attributes: &MESH_INSTANCE_ATTRS,
                }),
            ],
            compilation_options: wgpu::PipelineCompilationOptions::default(),
        },
        fragment: Some(wgpu::FragmentState {
            module: shader,
            entry_point: Some("fs_main"),
            targets: &[Some(wgpu::ColorTargetState {
                format: HDR_FORMAT,
                blend: None,
                write_mask: wgpu::ColorWrites::ALL,
            })],
            compilation_options: wgpu::PipelineCompilationOptions::default(),
        }),
        primitive: mesh_primitive(variant),
        depth_stencil: Some(depth_state(true, wgpu::CompareFunction::Less)),
        multisample: wgpu::MultisampleState::default(),
        multiview_mask: None,
        cache: None,
    })
}

/// The silhouette mask pipeline: the prepass's, writing the `R8Unorm` style index.
fn build_silhouette_mask_pipeline(
    device: &wgpu::Device,
    label: &str,
    shader: &wgpu::ShaderModule,
    layout: &wgpu::PipelineLayout,
    variant: MeshVariant,
) -> wgpu::RenderPipeline {
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(label),
        layout: Some(layout),
        vertex: wgpu::VertexState {
            module: shader,
            entry_point: Some("vs_main"),
            buffers: &[
                Some(wgpu::VertexBufferLayout {
                    array_stride: std::mem::size_of::<MeshVertex>() as u64,
                    step_mode: wgpu::VertexStepMode::Vertex,
                    attributes: &MESH_VERTEX_ATTRS,
                }),
                Some(wgpu::VertexBufferLayout {
                    array_stride: std::mem::size_of::<MeshInstanceRaw>() as u64,
                    step_mode: wgpu::VertexStepMode::Instance,
                    attributes: &MESH_INSTANCE_ATTRS,
                }),
            ],
            compilation_options: wgpu::PipelineCompilationOptions::default(),
        },
        fragment: Some(wgpu::FragmentState {
            module: shader,
            entry_point: Some("fs_main"),
            targets: &[Some(wgpu::ColorTargetState {
                format: wgpu::TextureFormat::R8Unorm,
                blend: None,
                write_mask: wgpu::ColorWrites::ALL,
            })],
            compilation_options: wgpu::PipelineCompilationOptions::default(),
        }),
        primitive: mesh_primitive(variant),
        depth_stencil: Some(depth_state(true, wgpu::CompareFunction::Less)),
        multisample: wgpu::MultisampleState::default(),
        multiview_mask: None,
        cache: None,
    })
}

/// The decal receiver-id pipeline: the prepass's vertex stage into one `R32Float` target, no depth
/// attachment (the fragment tests `scene_depth` itself) and no blend. `variant` is the prepass's.
fn build_decal_receiver_pipeline(
    device: &wgpu::Device,
    label: &str,
    shader: &wgpu::ShaderModule,
    layout: &wgpu::PipelineLayout,
    variant: MeshVariant,
) -> wgpu::RenderPipeline {
    let format = wgpu::TextureFormat::R32Float;
    build_listed_redraw_pipeline(device, label, shader, layout, variant, format)
}

fn build_velocity_pipeline(
    device: &wgpu::Device,
    label: &str,
    shader: &wgpu::ShaderModule,
    layout: &wgpu::PipelineLayout,
    variant: MeshVariant,
) -> wgpu::RenderPipeline {
    let format = wgpu::TextureFormat::Rg16Float;
    build_listed_redraw_pipeline(device, label, shader, layout, variant, format)
}

/// A redraw of listed meshes with no depth attachment, the fragment testing against `scene_depth`.
fn build_listed_redraw_pipeline(
    device: &wgpu::Device,
    label: &str,
    shader: &wgpu::ShaderModule,
    layout: &wgpu::PipelineLayout,
    variant: MeshVariant,
    format: wgpu::TextureFormat,
) -> wgpu::RenderPipeline {
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(label),
        layout: Some(layout),
        vertex: wgpu::VertexState {
            module: shader,
            entry_point: Some("vs_main"),
            buffers: &[
                Some(wgpu::VertexBufferLayout {
                    array_stride: std::mem::size_of::<MeshVertex>() as u64,
                    step_mode: wgpu::VertexStepMode::Vertex,
                    attributes: &MESH_VERTEX_ATTRS,
                }),
                Some(wgpu::VertexBufferLayout {
                    array_stride: std::mem::size_of::<MeshInstanceRaw>() as u64,
                    step_mode: wgpu::VertexStepMode::Instance,
                    attributes: &MESH_INSTANCE_ATTRS,
                }),
            ],
            compilation_options: wgpu::PipelineCompilationOptions::default(),
        },
        fragment: Some(wgpu::FragmentState {
            module: shader,
            entry_point: Some("fs_main"),
            targets: &[Some(wgpu::ColorTargetState {
                format,
                blend: None,
                write_mask: wgpu::ColorWrites::ALL,
            })],
            compilation_options: wgpu::PipelineCompilationOptions::default(),
        }),
        primitive: mesh_primitive(variant),
        depth_stencil: None,
        multisample: wgpu::MultisampleState::default(),
        multiview_mask: None,
        cache: None,
    })
}

/// The procedural sky pipeline: a fullscreen triangle (no vertex buffer — positions from
/// `vertex_index`) drawn inside the scene pass at far depth. Depth compare LessEqual with **no depth
/// write**, so it fills only the pixels no mesh wrote closer; back-face culling off (the covering
/// triangle's winding is irrelevant). Targets the HDR scene texture like the mesh pass.
fn build_sky_pipeline(
    device: &wgpu::Device,
    label: &str,
    src: &str,
    layout: &wgpu::PipelineLayout,
) -> wgpu::RenderPipeline {
    let shader = module(device, label, src);
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(label),
        layout: Some(layout),
        vertex: wgpu::VertexState {
            module: &shader,
            entry_point: Some("vs_main"),
            buffers: &[],
            compilation_options: wgpu::PipelineCompilationOptions::default(),
        },
        fragment: Some(wgpu::FragmentState {
            module: &shader,
            entry_point: Some("fs_main"),
            targets: &[Some(wgpu::ColorTargetState {
                format: HDR_FORMAT,
                blend: None,
                write_mask: wgpu::ColorWrites::ALL,
            })],
            compilation_options: wgpu::PipelineCompilationOptions::default(),
        }),
        primitive: wgpu::PrimitiveState::default(),
        // Far depth, LessEqual, no write: draw only where the cleared background depth (1.0) survives.
        depth_stencil: Some(depth_state(false, wgpu::CompareFunction::LessEqual)),
        multisample: wgpu::MultisampleState::default(),
        multiview_mask: None,
        cache: None,
    })
}

/// The ground-marker pipeline: instanced flat quads, alpha-blended into the HDR scene target, depth
/// **tested but not written**.
///
/// `Less` with no write is what makes a telegraph behave like paint on the floor: the geometry
/// standing on it occludes it, and it occludes nothing itself — including the sprites and text drawn
/// after it in the same pass. Two-sided (no culling), because a marker seen from below is still the
/// same flat shape.
fn build_ground_marker_pipeline(
    device: &wgpu::Device,
    label: &str,
    src: &str,
    layout: &wgpu::PipelineLayout,
) -> wgpu::RenderPipeline {
    let shader = module(device, label, src);
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(label),
        layout: Some(layout),
        vertex: wgpu::VertexState {
            module: &shader,
            entry_point: Some("vs_main"),
            buffers: &[Some(wgpu::VertexBufferLayout {
                array_stride: std::mem::size_of::<GroundMarkerInstanceRaw>() as u64,
                step_mode: wgpu::VertexStepMode::Instance,
                attributes: &GROUND_MARKER_INSTANCE_ATTRS,
            })],
            compilation_options: wgpu::PipelineCompilationOptions::default(),
        },
        fragment: Some(wgpu::FragmentState {
            module: &shader,
            entry_point: Some("fs_main"),
            targets: &[Some(wgpu::ColorTargetState {
                format: HDR_FORMAT,
                blend: Some(alpha_blend()),
                write_mask: wgpu::ColorWrites::ALL,
            })],
            compilation_options: wgpu::PipelineCompilationOptions::default(),
        }),
        primitive: wgpu::PrimitiveState::default(),
        depth_stencil: Some(depth_state(false, wgpu::CompareFunction::Less)),
        multisample: wgpu::MultisampleState::default(),
        multiview_mask: None,
        cache: None,
    })
}

fn build_sprite_pipeline(
    device: &wgpu::Device,
    label: &str,
    src: &str,
    layout: &wgpu::PipelineLayout,
) -> wgpu::RenderPipeline {
    let shader = module(device, label, src);
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(label),
        layout: Some(layout),
        vertex: wgpu::VertexState {
            module: &shader,
            entry_point: Some("vs_main"),
            buffers: &[Some(wgpu::VertexBufferLayout {
                array_stride: std::mem::size_of::<SpriteInstanceRaw>() as u64,
                step_mode: wgpu::VertexStepMode::Instance,
                attributes: &SPRITE_INSTANCE_ATTRS,
            })],
            compilation_options: wgpu::PipelineCompilationOptions::default(),
        },
        fragment: Some(wgpu::FragmentState {
            module: &shader,
            entry_point: Some("fs_main"),
            targets: &[Some(wgpu::ColorTargetState {
                format: HDR_FORMAT,
                blend: Some(premultiplied_blend()),
                write_mask: wgpu::ColorWrites::ALL,
            })],
            compilation_options: wgpu::PipelineCompilationOptions::default(),
        }),
        primitive: wgpu::PrimitiveState::default(),
        depth_stencil: Some(depth_state(false, wgpu::CompareFunction::LessEqual)),
        multisample: wgpu::MultisampleState::default(),
        multiview_mask: None,
        cache: None,
    })
}

/// A particle pipeline variant: which of the shader's `TEXTURED` and `SOFT` overrides are on. The
/// plain variant runs exactly the untextured disc code.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ParticleVariant {
    textured: bool,
    soft: bool,
}

impl ParticleVariant {
    const PLAIN: Self = Self {
        textured: false,
        soft: false,
    };
    /// The three non-plain variants, in [`ParticleVariants`] order.
    const OTHERS: [Self; 3] = [
        Self {
            textured: true,
            soft: false,
        },
        Self {
            textured: false,
            soft: true,
        },
        Self {
            textured: true,
            soft: true,
        },
    ];

    fn constants(self) -> &'static [(&'static str, f64)] {
        match (self.textured, self.soft) {
            (false, false) => &[],
            (true, false) => &[("TEXTURED", 1.0)],
            (false, true) => &[("SOFT", 1.0)],
            (true, true) => &[("TEXTURED", 1.0), ("SOFT", 1.0)],
        }
    }
}

/// The particle shader's non-plain variants for each of its three targets, indexed as
/// [`ParticleVariant::OTHERS`].
struct ParticleVariants {
    main: [wgpu::RenderPipeline; 3],
    transparent_depth: [wgpu::RenderPipeline; 3],
    transparent_medium: [wgpu::RenderPipeline; 3],
}

impl ParticleVariants {
    fn build(device: &wgpu::Device, label: &str, src: &str, layout: &wgpu::PipelineLayout) -> Self {
        let shader = module(device, label, src);
        let layer = |format, variant: ParticleVariant| {
            build_layer_pipeline_with(
                device,
                label,
                &shader,
                layout,
                layer_draw(ShaderId::Particle).expect("the particle shader has layer twins"),
                format,
                variant.constants(),
            )
        };
        Self {
            main: ParticleVariant::OTHERS.map(|variant| {
                build_particle_pipeline_with(device, label, &shader, layout, variant)
            }),
            transparent_depth: ParticleVariant::OTHERS
                .map(|variant| layer(wgpu::TextureFormat::Rg16Float, variant)),
            transparent_medium: ParticleVariant::OTHERS
                .map(|variant| layer(wgpu::TextureFormat::Rgba16Float, variant)),
        }
    }
}

/// `LessEqual` with no write is the sprite pass's depth policy: a particle is occluded by the
/// geometry in front of it and occludes nothing itself, so the whole sorted list blends in one draw.
/// Two-sided (no culling), because a camera-facing disc has no meaningful back.
fn build_particle_pipeline(
    device: &wgpu::Device,
    label: &str,
    src: &str,
    layout: &wgpu::PipelineLayout,
    variant: ParticleVariant,
) -> wgpu::RenderPipeline {
    let shader = module(device, label, src);
    build_particle_pipeline_with(device, label, &shader, layout, variant)
}

fn build_particle_pipeline_with(
    device: &wgpu::Device,
    label: &str,
    shader: &wgpu::ShaderModule,
    layout: &wgpu::PipelineLayout,
    variant: ParticleVariant,
) -> wgpu::RenderPipeline {
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(label),
        layout: Some(layout),
        vertex: wgpu::VertexState {
            module: shader,
            entry_point: Some("vs_main"),
            buffers: &[Some(wgpu::VertexBufferLayout {
                array_stride: std::mem::size_of::<ParticleInstanceRaw>() as u64,
                step_mode: wgpu::VertexStepMode::Instance,
                attributes: &PARTICLE_INSTANCE_ATTRS,
            })],
            compilation_options: wgpu::PipelineCompilationOptions::default(),
        },
        fragment: Some(wgpu::FragmentState {
            module: shader,
            entry_point: Some("fs_main"),
            targets: &[Some(wgpu::ColorTargetState {
                format: HDR_FORMAT,
                blend: Some(premultiplied_blend()),
                write_mask: wgpu::ColorWrites::ALL,
            })],
            compilation_options: wgpu::PipelineCompilationOptions {
                constants: variant.constants(),
                ..Default::default()
            },
        }),
        primitive: wgpu::PrimitiveState::default(),
        depth_stencil: Some(depth_state(false, wgpu::CompareFunction::LessEqual)),
        multisample: wgpu::MultisampleState::default(),
        multiview_mask: None,
        cache: None,
    })
}

fn build_text_pipeline(
    device: &wgpu::Device,
    label: &str,
    src: &str,
    layout: &wgpu::PipelineLayout,
) -> wgpu::RenderPipeline {
    let shader = module(device, label, src);
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(label),
        layout: Some(layout),
        vertex: wgpu::VertexState {
            module: &shader,
            entry_point: Some("vs_main"),
            buffers: &[Some(wgpu::VertexBufferLayout {
                array_stride: std::mem::size_of::<TextVertexRaw>() as u64,
                step_mode: wgpu::VertexStepMode::Vertex,
                attributes: &TEXT_VERTEX_ATTRS,
            })],
            compilation_options: wgpu::PipelineCompilationOptions::default(),
        },
        fragment: Some(wgpu::FragmentState {
            module: &shader,
            entry_point: Some("fs_main"),
            targets: &[Some(wgpu::ColorTargetState {
                format: HDR_FORMAT,
                blend: Some(alpha_blend()),
                write_mask: wgpu::ColorWrites::ALL,
            })],
            compilation_options: wgpu::PipelineCompilationOptions::default(),
        }),
        primitive: wgpu::PrimitiveState::default(),
        depth_stencil: Some(depth_state(false, wgpu::CompareFunction::Always)),
        multisample: wgpu::MultisampleState::default(),
        multiview_mask: None,
        cache: None,
    })
}

/// The weapon-trail pipeline: a non-instanced triangle list under the particles' premultiplied
/// blend (the additive choice rides on the vertex), `LessEqual` with no depth write, two-sided
/// because a swept band is seen from both faces.
fn build_trail_pipeline(
    device: &wgpu::Device,
    label: &str,
    src: &str,
    layout: &wgpu::PipelineLayout,
) -> wgpu::RenderPipeline {
    let shader = module(device, label, src);
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(label),
        layout: Some(layout),
        vertex: wgpu::VertexState {
            module: &shader,
            entry_point: Some("vs_main"),
            buffers: &[Some(wgpu::VertexBufferLayout {
                array_stride: std::mem::size_of::<TrailVertexRaw>() as u64,
                step_mode: wgpu::VertexStepMode::Vertex,
                attributes: &TRAIL_VERTEX_ATTRS,
            })],
            compilation_options: wgpu::PipelineCompilationOptions::default(),
        },
        fragment: Some(wgpu::FragmentState {
            module: &shader,
            entry_point: Some("fs_main"),
            targets: &[Some(wgpu::ColorTargetState {
                format: HDR_FORMAT,
                blend: Some(premultiplied_blend()),
                write_mask: wgpu::ColorWrites::ALL,
            })],
            compilation_options: wgpu::PipelineCompilationOptions::default(),
        }),
        primitive: wgpu::PrimitiveState {
            topology: wgpu::PrimitiveTopology::TriangleList,
            cull_mode: None,
            ..wgpu::PrimitiveState::default()
        },
        depth_stencil: Some(depth_state(false, wgpu::CompareFunction::LessEqual)),
        multisample: wgpu::MultisampleState::default(),
        multiview_mask: None,
        cache: None,
    })
}

/// What differs between the sprite, particle and text twins that draw into the transparent layer.
struct LayerDraw<'a> {
    vertex_entry: &'static str,
    /// The vertex buffer layout, `None` for a draw that decodes its quads from the instance index.
    buffer: Option<wgpu::VertexBufferLayout<'a>>,
    /// The kind's own depth compare, so the layer is covered exactly where the colour was.
    depth_compare: wgpu::CompareFunction,
}

/// The twin of a transparent kind's pipeline that writes the transparent layer: the same module and
/// layout, entry `fs_depth`, premultiplied blending. `Rg16Float` writes red and green; `Rgba16Float`
/// (the layer that carries the weighted medium) adds blue and leaves alpha alone.
fn build_layer_pipeline(
    device: &wgpu::Device,
    label: &str,
    src: &str,
    layout: &wgpu::PipelineLayout,
    draw: LayerDraw<'_>,
    format: wgpu::TextureFormat,
    constants: &[(&str, f64)],
) -> wgpu::RenderPipeline {
    let shader = module(device, label, src);
    build_layer_pipeline_with(device, label, &shader, layout, draw, format, constants)
}

fn build_layer_pipeline_with(
    device: &wgpu::Device,
    label: &str,
    shader: &wgpu::ShaderModule,
    layout: &wgpu::PipelineLayout,
    draw: LayerDraw<'_>,
    format: wgpu::TextureFormat,
    constants: &[(&str, f64)],
) -> wgpu::RenderPipeline {
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(label),
        layout: Some(layout),
        vertex: wgpu::VertexState {
            module: shader,
            entry_point: Some(draw.vertex_entry),
            buffers: &draw.buffer.map(Some).into_iter().collect::<Vec<_>>(),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
        },
        fragment: Some(wgpu::FragmentState {
            module: shader,
            entry_point: Some("fs_depth"),
            targets: &[Some(wgpu::ColorTargetState {
                format,
                blend: Some(premultiplied_blend()),
                write_mask: if format == wgpu::TextureFormat::Rgba16Float {
                    wgpu::ColorWrites::RED | wgpu::ColorWrites::GREEN | wgpu::ColorWrites::BLUE
                } else {
                    wgpu::ColorWrites::RED | wgpu::ColorWrites::GREEN
                },
            })],
            compilation_options: wgpu::PipelineCompilationOptions {
                constants,
                ..Default::default()
            },
        }),
        primitive: wgpu::PrimitiveState::default(),
        depth_stencil: Some(depth_state(false, draw.depth_compare)),
        multisample: wgpu::MultisampleState::default(),
        multiview_mask: None,
        cache: None,
    })
}

fn build_ui_rect_pipeline(
    device: &wgpu::Device,
    label: &str,
    src: &str,
    layout: &wgpu::PipelineLayout,
) -> wgpu::RenderPipeline {
    let shader = module(device, label, src);
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(label),
        layout: Some(layout),
        vertex: wgpu::VertexState {
            module: &shader,
            entry_point: Some("vs_main"),
            buffers: &[Some(wgpu::VertexBufferLayout {
                array_stride: std::mem::size_of::<UiRectInstanceRaw>() as u64,
                step_mode: wgpu::VertexStepMode::Instance,
                attributes: &UI_RECT_INSTANCE_ATTRS,
            })],
            compilation_options: wgpu::PipelineCompilationOptions::default(),
        },
        fragment: Some(wgpu::FragmentState {
            module: &shader,
            entry_point: Some("fs_main"),
            targets: &[Some(wgpu::ColorTargetState {
                format: OUTPUT_FORMAT,
                blend: Some(premultiplied_blend()),
                write_mask: wgpu::ColorWrites::ALL,
            })],
            compilation_options: wgpu::PipelineCompilationOptions::default(),
        }),
        primitive: wgpu::PrimitiveState::default(),
        depth_stencil: None,
        multisample: wgpu::MultisampleState::default(),
        multiview_mask: None,
        cache: None,
    })
}

fn build_ui_shape_pipeline(
    device: &wgpu::Device,
    label: &str,
    src: &str,
    layout: &wgpu::PipelineLayout,
) -> wgpu::RenderPipeline {
    let shader = module(device, label, src);
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(label),
        layout: Some(layout),
        vertex: wgpu::VertexState {
            module: &shader,
            entry_point: Some("vs_main"),
            buffers: &[Some(wgpu::VertexBufferLayout {
                array_stride: std::mem::size_of::<UiShapeInstanceRaw>() as u64,
                step_mode: wgpu::VertexStepMode::Instance,
                attributes: &UI_SHAPE_INSTANCE_ATTRS,
            })],
            compilation_options: wgpu::PipelineCompilationOptions::default(),
        },
        fragment: Some(wgpu::FragmentState {
            module: &shader,
            entry_point: Some("fs_main"),
            targets: &[Some(wgpu::ColorTargetState {
                format: OUTPUT_FORMAT,
                blend: Some(premultiplied_blend()),
                write_mask: wgpu::ColorWrites::ALL,
            })],
            compilation_options: wgpu::PipelineCompilationOptions::default(),
        }),
        primitive: wgpu::PrimitiveState::default(),
        depth_stencil: None,
        multisample: wgpu::MultisampleState::default(),
        multiview_mask: None,
        cache: None,
    })
}

fn build_ui_polygon_pipeline(
    device: &wgpu::Device,
    label: &str,
    src: &str,
    layout: &wgpu::PipelineLayout,
) -> wgpu::RenderPipeline {
    let shader = module(device, label, src);
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(label),
        layout: Some(layout),
        vertex: wgpu::VertexState {
            module: &shader,
            entry_point: Some("vs_main"),
            buffers: &[Some(wgpu::VertexBufferLayout {
                array_stride: std::mem::size_of::<UiPolygonVertexRaw>() as u64,
                step_mode: wgpu::VertexStepMode::Vertex,
                attributes: &UI_POLYGON_VERTEX_ATTRS,
            })],
            compilation_options: wgpu::PipelineCompilationOptions::default(),
        },
        fragment: Some(wgpu::FragmentState {
            module: &shader,
            entry_point: Some("fs_main"),
            targets: &[Some(wgpu::ColorTargetState {
                format: OUTPUT_FORMAT,
                blend: Some(premultiplied_blend()),
                write_mask: wgpu::ColorWrites::ALL,
            })],
            compilation_options: wgpu::PipelineCompilationOptions::default(),
        }),
        primitive: wgpu::PrimitiveState::default(),
        depth_stencil: None,
        multisample: wgpu::MultisampleState::default(),
        multiview_mask: None,
        cache: None,
    })
}

fn build_ui_text_pipeline(
    device: &wgpu::Device,
    label: &str,
    src: &str,
    layout: &wgpu::PipelineLayout,
    fragment_entry: &str,
) -> wgpu::RenderPipeline {
    let shader = module(device, label, src);
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(label),
        layout: Some(layout),
        vertex: wgpu::VertexState {
            module: &shader,
            entry_point: Some("vs_main"),
            buffers: &[Some(wgpu::VertexBufferLayout {
                array_stride: std::mem::size_of::<UiTextVertexRaw>() as u64,
                step_mode: wgpu::VertexStepMode::Vertex,
                attributes: &UI_TEXT_VERTEX_ATTRS,
            })],
            compilation_options: wgpu::PipelineCompilationOptions::default(),
        },
        fragment: Some(wgpu::FragmentState {
            module: &shader,
            entry_point: Some(fragment_entry),
            targets: &[Some(wgpu::ColorTargetState {
                format: OUTPUT_FORMAT,
                blend: Some(alpha_blend()),
                write_mask: wgpu::ColorWrites::ALL,
            })],
            compilation_options: wgpu::PipelineCompilationOptions::default(),
        }),
        primitive: wgpu::PrimitiveState::default(),
        depth_stencil: None,
        multisample: wgpu::MultisampleState::default(),
        multiview_mask: None,
        cache: None,
    })
}

/// The debug lines: a `LineList` of per-vertex `(position, color)` drawn onto the overlay's LDR
/// target. No depth attachment — the fragment shader tests scene depth itself, to dim rather than
/// discard what geometry hides.
fn build_debug_line_pipeline(
    device: &wgpu::Device,
    label: &str,
    src: &str,
    layout: &wgpu::PipelineLayout,
) -> wgpu::RenderPipeline {
    let shader = module(device, label, src);
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(label),
        layout: Some(layout),
        vertex: wgpu::VertexState {
            module: &shader,
            entry_point: Some("vs_main"),
            buffers: &[Some(wgpu::VertexBufferLayout {
                array_stride: std::mem::size_of::<DebugLineVertexRaw>() as u64,
                step_mode: wgpu::VertexStepMode::Vertex,
                attributes: &DEBUG_LINE_VERTEX_ATTRS,
            })],
            compilation_options: wgpu::PipelineCompilationOptions::default(),
        },
        fragment: Some(wgpu::FragmentState {
            module: &shader,
            entry_point: Some("fs_main"),
            targets: &[Some(wgpu::ColorTargetState {
                format: OUTPUT_FORMAT,
                blend: Some(alpha_blend()),
                write_mask: wgpu::ColorWrites::ALL,
            })],
            compilation_options: wgpu::PipelineCompilationOptions::default(),
        }),
        primitive: wgpu::PrimitiveState {
            topology: wgpu::PrimitiveTopology::LineList,
            ..wgpu::PrimitiveState::default()
        },
        depth_stencil: None,
        multisample: wgpu::MultisampleState::default(),
        multiview_mask: None,
        cache: None,
    })
}

fn build_fullscreen_pipeline(
    device: &wgpu::Device,
    label: &str,
    src: &str,
    layout: &wgpu::PipelineLayout,
    format: wgpu::TextureFormat,
    blend: Option<wgpu::BlendState>,
) -> wgpu::RenderPipeline {
    let shader = module(device, label, src);
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(label),
        layout: Some(layout),
        vertex: wgpu::VertexState {
            module: &shader,
            entry_point: Some("vs_main"),
            buffers: &[],
            compilation_options: wgpu::PipelineCompilationOptions::default(),
        },
        fragment: Some(wgpu::FragmentState {
            module: &shader,
            entry_point: Some("fs_main"),
            targets: &[Some(wgpu::ColorTargetState {
                format,
                blend,
                write_mask: wgpu::ColorWrites::ALL,
            })],
            compilation_options: wgpu::PipelineCompilationOptions::default(),
        }),
        primitive: wgpu::PrimitiveState::default(),
        depth_stencil: None,
        multisample: wgpu::MultisampleState::default(),
        multiview_mask: None,
        cache: None,
    })
}

/// The projector pipeline: a cube volume per instance with no vertex buffers, back faces only (each
/// covered pixel once, and a camera inside the volume still draws), no depth test, multiplied into
/// the HDR scene (`dst * src`, alpha untouched).
fn build_projector_pipeline(
    device: &wgpu::Device,
    label: &str,
    src: &str,
    layout: &wgpu::PipelineLayout,
) -> wgpu::RenderPipeline {
    projector_pipeline(
        device,
        label,
        src,
        layout,
        ("vs_main", "fs_main"),
        PROJECTOR_MULTIPLY,
    )
}

/// `dst * src`, alpha untouched: the projector's multiply.
const PROJECTOR_MULTIPLY: wgpu::BlendState = wgpu::BlendState {
    color: wgpu::BlendComponent {
        src_factor: wgpu::BlendFactor::Zero,
        dst_factor: wgpu::BlendFactor::Src,
        operation: wgpu::BlendOperation::Add,
    },
    alpha: wgpu::BlendComponent {
        src_factor: wgpu::BlendFactor::Zero,
        dst_factor: wgpu::BlendFactor::One,
        operation: wgpu::BlendOperation::Add,
    },
};

/// The draws of the lit decal pass, in the order of [`ShaderPipelines::lit`]. A decal runs its base
/// then its finish; the copy is the pass's first draw.
#[derive(Clone, Copy)]
enum LitDraw {
    /// The decal's shaded surface, blended by its coverage, with the painted normal and F0.
    AlphaBase,
    /// The alpha decal's roughness, completing the lerp the base started.
    AlphaFinish,
    /// A coat's tint: the lit colour multiplied toward the decal's, with the painted normal and F0.
    CoatBase,
    /// A coat's specular lobe, added, and its roughness.
    CoatFinish,
    /// `scene_normal` copied into `lit_normal`.
    Copy,
}

const LIT_ADD: wgpu::BlendComponent = wgpu::BlendComponent {
    src_factor: wgpu::BlendFactor::One,
    dst_factor: wgpu::BlendFactor::One,
    operation: wgpu::BlendOperation::Add,
};

/// Destination alpha untouched.
const LIT_KEEP_ALPHA: wgpu::BlendComponent = wgpu::BlendComponent {
    src_factor: wgpu::BlendFactor::Zero,
    dst_factor: wgpu::BlendFactor::One,
    operation: wgpu::BlendOperation::Add,
};

/// `dst * (1 - src.a) + src`: a lit decal's premultiplied surface.
const LIT_OVER: wgpu::BlendComponent = wgpu::BlendComponent {
    src_factor: wgpu::BlendFactor::One,
    dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
    operation: wgpu::BlendOperation::Add,
};

/// Colour `dst * (1 - src.a) + src`, destination alpha untouched: a lit decal's scene colour.
const LIT_ALPHA: wgpu::BlendState = wgpu::BlendState {
    color: LIT_OVER,
    alpha: LIT_KEEP_ALPHA,
};

/// The base draw's normal + roughness: the normal blended over, the roughness scaled by `1 - c`.
const LIT_SURFACE_BASE: wgpu::BlendState = wgpu::BlendState {
    color: LIT_OVER,
    alpha: wgpu::BlendComponent {
        src_factor: wgpu::BlendFactor::Zero,
        dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
        operation: wgpu::BlendOperation::Add,
    },
};

/// The finish draw's roughness: `c * r` added onto the alpha channel.
const LIT_SURFACE_FINISH: wgpu::BlendState = wgpu::BlendState {
    color: LIT_KEEP_ALPHA,
    alpha: LIT_ADD,
};

/// One colour target of a lit decal pipeline.
fn lit_target(
    format: wgpu::TextureFormat,
    blend: Option<wgpu::BlendState>,
    write_mask: wgpu::ColorWrites,
) -> Option<wgpu::ColorTargetState> {
    Some(wgpu::ColorTargetState {
        format,
        blend,
        write_mask,
    })
}

/// One pipeline of the lit decal pass, over its three targets.
fn build_lit_draw(
    device: &wgpu::Device,
    label: &str,
    src: &str,
    layout: &wgpu::PipelineLayout,
    (vs, fs): (&str, &str),
    cull: Option<wgpu::Face>,
    targets: [Option<wgpu::ColorTargetState>; 3],
) -> wgpu::RenderPipeline {
    let shader = module(device, label, src);
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(label),
        layout: Some(layout),
        vertex: wgpu::VertexState {
            module: &shader,
            entry_point: Some(vs),
            buffers: &[],
            compilation_options: wgpu::PipelineCompilationOptions::default(),
        },
        fragment: Some(wgpu::FragmentState {
            module: &shader,
            entry_point: Some(fs),
            targets: &targets,
            compilation_options: wgpu::PipelineCompilationOptions::default(),
        }),
        primitive: wgpu::PrimitiveState {
            cull_mode: cull,
            ..Default::default()
        },
        depth_stencil: None,
        multisample: wgpu::MultisampleState::default(),
        multiview_mask: None,
        cache: None,
    })
}

/// The surface ribbons' base, finish and copy, with the lit decals' targets and blends.
fn build_ribbon_pipelines(
    device: &wgpu::Device,
    label: &str,
    src: &str,
    layout: &wgpu::PipelineLayout,
) -> [wgpu::RenderPipeline; 3] {
    use wgpu::ColorWrites as W;
    let build =
        |entries, cull, targets| build_lit_draw(device, label, src, layout, entries, cull, targets);
    let boxed = Some(wgpu::Face::Front);
    let untouched = |format| lit_target(format, None, W::empty());
    [
        build(
            ("vs_ribbon", "fs_ribbon_base"),
            boxed,
            [
                lit_target(HDR_FORMAT, Some(LIT_ALPHA), W::ALL),
                lit_target(HDR_FORMAT, Some(LIT_SURFACE_BASE), W::ALL),
                lit_target(OUTPUT_FORMAT, Some(LIT_ALPHA), W::RED | W::GREEN | W::BLUE),
            ],
        ),
        build(
            ("vs_ribbon", "fs_ribbon_finish"),
            boxed,
            [
                lit_target(HDR_FORMAT, Some(PROJECTOR_ADD), W::ALL),
                lit_target(HDR_FORMAT, Some(LIT_SURFACE_FINISH), W::ALPHA),
                untouched(OUTPUT_FORMAT),
            ],
        ),
        build(
            ("vs_main", "fs_ribbon_copy"),
            None,
            [
                untouched(HDR_FORMAT),
                lit_target(HDR_FORMAT, None, W::ALL),
                untouched(OUTPUT_FORMAT),
            ],
        ),
    ]
}

/// The lit decal pass's pipelines in [`LitDraw`] order. Every one has the pass's three targets:
/// `scene`, `lit_normal` and `scene_specular`; the write masks pick the ones a draw touches.
fn build_lit_pipelines(
    device: &wgpu::Device,
    label: &str,
    src: &str,
    layout: &wgpu::PipelineLayout,
) -> [wgpu::RenderPipeline; 5] {
    use wgpu::ColorWrites as W;
    let rgb = W::RED | W::GREEN | W::BLUE;
    let build =
        |entries, cull, targets| build_lit_draw(device, label, src, layout, entries, cull, targets);
    let boxed = Some(wgpu::Face::Front);
    let scene = |blend, mask| lit_target(HDR_FORMAT, Some(blend), mask);
    let base_surface = lit_target(HDR_FORMAT, Some(LIT_SURFACE_BASE), W::ALL);
    let base_f0 = lit_target(OUTPUT_FORMAT, Some(LIT_ALPHA), rgb);
    let finish_surface = lit_target(HDR_FORMAT, Some(LIT_SURFACE_FINISH), W::ALPHA);
    let untouched = |format| lit_target(format, None, W::empty());
    [
        build(
            ("vs_lit", "fs_lit_alpha_base"),
            boxed,
            [
                scene(LIT_ALPHA, W::ALL),
                base_surface.clone(),
                base_f0.clone(),
            ],
        ),
        build(
            ("vs_lit", "fs_lit_alpha_finish"),
            boxed,
            [
                scene(PROJECTOR_ADD, W::ALL),
                finish_surface.clone(),
                untouched(OUTPUT_FORMAT),
            ],
        ),
        build(
            ("vs_lit", "fs_lit_coat_base"),
            boxed,
            [scene(PROJECTOR_MULTIPLY, W::ALL), base_surface, base_f0],
        ),
        build(
            ("vs_lit", "fs_lit_coat_finish"),
            boxed,
            [
                scene(PROJECTOR_ADD, W::ALL),
                finish_surface,
                untouched(OUTPUT_FORMAT),
            ],
        ),
        build(
            ("vs_main", "fs_lit_copy"),
            None,
            [
                untouched(HDR_FORMAT),
                lit_target(HDR_FORMAT, None, W::ALL),
                untouched(OUTPUT_FORMAT),
            ],
        ),
    ]
}

/// `dst + src`, alpha untouched: the projector's add.
const PROJECTOR_ADD: wgpu::BlendState = wgpu::BlendState {
    color: wgpu::BlendComponent {
        src_factor: wgpu::BlendFactor::One,
        dst_factor: wgpu::BlendFactor::One,
        operation: wgpu::BlendOperation::Add,
    },
    alpha: wgpu::BlendComponent {
        src_factor: wgpu::BlendFactor::Zero,
        dst_factor: wgpu::BlendFactor::One,
        operation: wgpu::BlendOperation::Add,
    },
};

/// A decal pipeline of the projector shader: the drop shadow's cube volume under the decal entry
/// points, with `blend`.
fn build_decal_pipeline(
    device: &wgpu::Device,
    label: &str,
    src: &str,
    layout: &wgpu::PipelineLayout,
    blend: wgpu::BlendState,
) -> wgpu::RenderPipeline {
    projector_pipeline(device, label, src, layout, ("vs_decal", "fs_decal"), blend)
}

fn projector_pipeline(
    device: &wgpu::Device,
    label: &str,
    src: &str,
    layout: &wgpu::PipelineLayout,
    (vs, fs): (&str, &str),
    blend: wgpu::BlendState,
) -> wgpu::RenderPipeline {
    let shader = module(device, label, src);
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(label),
        layout: Some(layout),
        vertex: wgpu::VertexState {
            module: &shader,
            entry_point: Some(vs),
            buffers: &[],
            compilation_options: wgpu::PipelineCompilationOptions::default(),
        },
        fragment: Some(wgpu::FragmentState {
            module: &shader,
            entry_point: Some(fs),
            targets: &[Some(wgpu::ColorTargetState {
                format: HDR_FORMAT,
                blend: Some(blend),
                write_mask: wgpu::ColorWrites::ALL,
            })],
            compilation_options: wgpu::PipelineCompilationOptions::default(),
        }),
        primitive: wgpu::PrimitiveState {
            cull_mode: Some(wgpu::Face::Front),
            ..Default::default()
        },
        depth_stencil: None,
        multisample: wgpu::MultisampleState::default(),
        multiview_mask: None,
        cache: None,
    })
}

/// The probe face pipeline: the lit face and its emissive part, two HDR targets, no blending.
fn build_probe_face_pipeline(
    device: &wgpu::Device,
    label: &str,
    src: &str,
    layout: &wgpu::PipelineLayout,
) -> wgpu::RenderPipeline {
    let shader = module(device, label, src);
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(label),
        layout: Some(layout),
        vertex: wgpu::VertexState {
            module: &shader,
            entry_point: Some("vs_main"),
            buffers: &[],
            compilation_options: wgpu::PipelineCompilationOptions::default(),
        },
        fragment: Some(wgpu::FragmentState {
            module: &shader,
            entry_point: Some("fs_main"),
            targets: &[(); 2].map(|()| {
                Some(wgpu::ColorTargetState {
                    format: HDR_FORMAT,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })
            }),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
        }),
        primitive: wgpu::PrimitiveState::default(),
        depth_stencil: None,
        multisample: wgpu::MultisampleState::default(),
        multiview_mask: None,
        cache: None,
    })
}

/// A colour attachment that clears to transparent black and stores.
fn clear_transparent(view: &wgpu::TextureView) -> wgpu::RenderPassColorAttachment<'_> {
    wgpu::RenderPassColorAttachment {
        view,
        depth_slice: None,
        resolve_target: None,
        ops: wgpu::Operations {
            load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
            store: wgpu::StoreOp::Store,
        },
    }
}

/// The reflections pipeline: a fullscreen draw added onto the scene's colour (`One + One`; the
/// scene's alpha is kept). Adding a zero source leaves the target's bits untouched.
fn build_reflections_pipeline(
    device: &wgpu::Device,
    label: &str,
    src: &str,
    layout: &wgpu::PipelineLayout,
) -> wgpu::RenderPipeline {
    let add = |src_factor, dst_factor| wgpu::BlendComponent {
        src_factor,
        dst_factor,
        operation: wgpu::BlendOperation::Add,
    };
    let blend = wgpu::BlendState {
        color: add(wgpu::BlendFactor::One, wgpu::BlendFactor::One),
        alpha: add(wgpu::BlendFactor::Zero, wgpu::BlendFactor::One),
    };
    build_fullscreen_pipeline(device, label, src, layout, HDR_FORMAT, Some(blend))
}

/// The reflections pipeline with SSR on: `fs_split` adds the fill onto the scene and writes it to the
/// `refl_fill` target beside it, without blending.
fn build_reflections_split_pipeline(
    device: &wgpu::Device,
    label: &str,
    src: &str,
    layout: &wgpu::PipelineLayout,
) -> wgpu::RenderPipeline {
    let add = |src_factor, dst_factor| wgpu::BlendComponent {
        src_factor,
        dst_factor,
        operation: wgpu::BlendOperation::Add,
    };
    let additive = wgpu::BlendState {
        color: add(wgpu::BlendFactor::One, wgpu::BlendFactor::One),
        alpha: add(wgpu::BlendFactor::Zero, wgpu::BlendFactor::One),
    };
    let target = |blend| {
        Some(wgpu::ColorTargetState {
            format: HDR_FORMAT,
            blend,
            write_mask: wgpu::ColorWrites::ALL,
        })
    };
    let shader = module(device, label, src);
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(label),
        layout: Some(layout),
        vertex: wgpu::VertexState {
            module: &shader,
            entry_point: Some("vs_main"),
            buffers: &[],
            compilation_options: wgpu::PipelineCompilationOptions::default(),
        },
        fragment: Some(wgpu::FragmentState {
            module: &shader,
            entry_point: Some("fs_split"),
            targets: &[target(Some(additive)), target(None)],
            compilation_options: wgpu::PipelineCompilationOptions::default(),
        }),
        primitive: wgpu::PrimitiveState::default(),
        depth_stencil: None,
        multisample: wgpu::MultisampleState::default(),
        multiview_mask: None,
        cache: None,
    })
}

#[cfg(test)]
mod tests;
