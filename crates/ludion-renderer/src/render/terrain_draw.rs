//! Terrain in the `scene`, `prepass`, `decal_receivers` and sun `shadow` passes: its pipelines, one frame's selection
//! and upload, the draw, and the work counters the dumps carry. Kept beside `render.rs` rather than
//! in it.

use std::ops::Range;
use std::sync::OnceLock;

use bytemuck::Zeroable;
use ludion_core::diagnostics::Diagnostic;
use ludion_core::math::glam::{Mat4, Vec3};
use ludion_render_graph::RenderGraph;

use super::{
    HDR_FORMAT, LayoutId, MATERIAL_GROUP, MeshVariant, OUTPUT_FORMAT, Renderer, ShaderId,
    ShaderPipelines, depth_state, init_buffer, mesh_primitive, module, shadow_depth_state,
};
use crate::cull::Frustum;
use crate::graph::pass;
use crate::quality::MAX_SUN_CASCADES;
use crate::scene::RenderScene;
use crate::terrain::gpu::{PATCH_ATTRIBUTES, TerrainBindGroups};
use crate::terrain::tree::{MAX_LEVELS, TerrainPatchRaw, TerrainTree};
use crate::terrain::{PATCH_QUADS, TerrainDraw};

/// A terrain shader's far-ring twins, drawn instead of its pipelines when the terrain has a ring.
/// Built on first use, so a game without a ring never compiles `vs_far` at boot. A shader reload
/// builds a fresh set and [`prime`](TerrainFarPipelines::prime)s it, so a broken twin refuses the
/// reload.
pub(super) struct TerrainFarPipelines {
    label: &'static str,
    shader: wgpu::ShaderModule,
    layout: wgpu::PipelineLayout,
    build: fn(&wgpu::Device, &str, &wgpu::ShaderModule, &wgpu::PipelineLayout) -> FarTwins,
    built: OnceLock<FarTwins>,
}

struct FarTwins {
    main: wgpu::RenderPipeline,
    /// The scene shader's alone, as is `capture`.
    medium: Option<wgpu::RenderPipeline>,
    capture: Option<wgpu::RenderPipeline>,
}

impl TerrainFarPipelines {
    fn new(
        label: &'static str,
        shader: &wgpu::ShaderModule,
        layout: &wgpu::PipelineLayout,
        build: fn(&wgpu::Device, &str, &wgpu::ShaderModule, &wgpu::PipelineLayout) -> FarTwins,
    ) -> Self {
        TerrainFarPipelines {
            label,
            shader: shader.clone(),
            layout: layout.clone(),
            build,
            built: OnceLock::new(),
        }
    }

    /// Builds the twins now, so a reload's error scope covers them.
    pub(super) fn prime(&self, device: &wgpu::Device) {
        self.get(device);
    }

    fn get(&self, device: &wgpu::Device) -> &FarTwins {
        self.built
            .get_or_init(|| (self.build)(device, self.label, &self.shader, &self.layout))
    }
}

/// Which of the camera's terrain pipelines a pass records.
#[derive(Clone, Copy)]
pub(super) enum CameraTerrain {
    Prepass,
    Scene,
    Medium,
    Capture,
    /// The decal receiver-id redraw.
    Receiver,
}

/// The vertex stages of the walkable patches and of the extended tree's.
const VERTEX: &str = "vs_main";
const FAR_VERTEX: &str = "vs_far";

fn color_target(
    format: wgpu::TextureFormat,
    write_mask: wgpu::ColorWrites,
) -> Option<wgpu::ColorTargetState> {
    Some(wgpu::ColorTargetState {
        format,
        blend: None,
        write_mask,
    })
}

/// The scene pass's three targets.
fn scene_targets() -> [Option<wgpu::ColorTargetState>; 3] {
    [HDR_FORMAT, HDR_FORMAT, OUTPUT_FORMAT]
        .map(|format| color_target(format, wgpu::ColorWrites::ALL))
}

/// The scene targets and `scene_medium`, which the ground writes nothing to: its white clear is the
/// whole medium.
fn medium_targets() -> Vec<Option<wgpu::ColorTargetState>> {
    let mut targets = scene_targets().to_vec();
    targets.push(color_target(
        wgpu::TextureFormat::R8Unorm,
        wgpu::ColorWrites::empty(),
    ));
    targets
}

fn capture_targets() -> [Option<wgpu::ColorTargetState>; 4] {
    [HDR_FORMAT, HDR_FORMAT, OUTPUT_FORMAT, HDR_FORMAT]
        .map(|format| color_target(format, wgpu::ColorWrites::ALL))
}

fn prepass_targets() -> [Option<wgpu::ColorTargetState>; 1] {
    [color_target(HDR_FORMAT, wgpu::ColorWrites::ALL)]
}

fn far_scene_twins(
    device: &wgpu::Device,
    label: &str,
    shader: &wgpu::ShaderModule,
    layout: &wgpu::PipelineLayout,
) -> FarTwins {
    let color = |entry, targets: &[Option<wgpu::ColorTargetState>]| {
        build_color(device, label, shader, layout, [FAR_VERTEX, entry], targets)
    };
    FarTwins {
        main: color("fs_far", &scene_targets()),
        medium: Some(color("fs_far", &medium_targets())),
        capture: Some(color("fs_far_capture", &capture_targets())),
    }
}

fn far_prepass_twins(
    device: &wgpu::Device,
    label: &str,
    shader: &wgpu::ShaderModule,
    layout: &wgpu::PipelineLayout,
) -> FarTwins {
    let entries = [FAR_VERTEX, "fs_far"];
    FarTwins {
        main: build_color(device, label, shader, layout, entries, &prepass_targets()),
        medium: None,
        capture: None,
    }
}

/// The scene pipeline with its medium-mask and probe-capture twins, and the far ring's three.
pub(super) fn terrain_pipelines(
    device: &wgpu::Device,
    label: &'static str,
    src: &str,
    layout: &wgpu::PipelineLayout,
) -> ShaderPipelines {
    let shader = module(device, label, src);
    let color = |entry, targets: &[Option<wgpu::ColorTargetState>]| {
        build_color(device, label, &shader, layout, [VERTEX, entry], targets)
    };
    let medium = color("fs_main", &medium_targets());
    let capture = color("fs_capture", &capture_targets());
    ShaderPipelines {
        main: color("fs_main", &scene_targets()),
        terrain_far: Some(TerrainFarPipelines::new(
            label,
            &shader,
            layout,
            far_scene_twins,
        )),
        // The mesh variants do not apply to the ground; every slot is the one twin.
        medium: Some(std::array::from_fn(|_| medium.clone())),
        variants: None,
        viewmodel: None,
        cascade_view: None,
        split: None,
        soft_shadow: None,
        capture: Some(std::array::from_fn(|_| capture.clone())),
        decal: None,
        lit: None,
        hdr: None,
        transparent_depth: None,
        transparent_medium: None,
        particle: None,
    }
}

pub(super) fn build_terrain_prepass_pipeline(
    device: &wgpu::Device,
    label: &'static str,
    src: &str,
    layout: &wgpu::PipelineLayout,
) -> ShaderPipelines {
    let shader = module(device, label, src);
    let entries = [VERTEX, "fs_main"];
    ShaderPipelines {
        main: build_color(device, label, &shader, layout, entries, &prepass_targets()),
        terrain_far: Some(TerrainFarPipelines::new(
            label,
            &shader,
            layout,
            far_prepass_twins,
        )),
        medium: None,
        variants: None,
        viewmodel: None,
        cascade_view: None,
        split: None,
        soft_shadow: None,
        capture: None,
        decal: None,
        lit: None,
        hdr: None,
        transparent_depth: None,
        transparent_medium: None,
        particle: None,
    }
}

fn receiver_pipeline(
    device: &wgpu::Device,
    label: &str,
    shader: &wgpu::ShaderModule,
    layout: &wgpu::PipelineLayout,
    vertex_entry: &str,
) -> wgpu::RenderPipeline {
    let targets = [color_target(
        wgpu::TextureFormat::R32Float,
        wgpu::ColorWrites::ALL,
    )];
    let fragment = wgpu::FragmentState {
        module: shader,
        entry_point: Some("fs_main"),
        targets: &targets,
        compilation_options: wgpu::PipelineCompilationOptions::default(),
    };
    // No depth attachment: the fragment tests `scene_depth` itself.
    build(
        device,
        label,
        shader,
        layout,
        vertex_entry,
        Some(fragment),
        None,
    )
}

fn far_receiver_twins(
    device: &wgpu::Device,
    label: &str,
    shader: &wgpu::ShaderModule,
    layout: &wgpu::PipelineLayout,
) -> FarTwins {
    FarTwins {
        main: receiver_pipeline(device, label, shader, layout, FAR_VERTEX),
        medium: None,
        capture: None,
    }
}

pub(super) fn build_terrain_receiver_pipeline(
    device: &wgpu::Device,
    label: &'static str,
    src: &str,
    layout: &wgpu::PipelineLayout,
) -> ShaderPipelines {
    let shader = module(device, label, src);
    ShaderPipelines {
        main: receiver_pipeline(device, label, &shader, layout, VERTEX),
        terrain_far: Some(TerrainFarPipelines::new(
            label,
            &shader,
            layout,
            far_receiver_twins,
        )),
        medium: None,
        variants: None,
        viewmodel: None,
        cascade_view: None,
        split: None,
        soft_shadow: None,
        capture: None,
        decal: None,
        lit: None,
        hdr: None,
        transparent_depth: None,
        transparent_medium: None,
        particle: None,
    }
}

/// The sun's caster: the shadow pipelines' depth state, with no fragment stage.
pub(super) fn build_terrain_shadow_pipeline(
    device: &wgpu::Device,
    label: &str,
    src: &str,
    layout: &wgpu::PipelineLayout,
) -> wgpu::RenderPipeline {
    let shader = module(device, label, src);
    let depth = Some(shadow_depth_state());
    build(device, label, &shader, layout, VERTEX, None, depth)
}

fn build_color(
    device: &wgpu::Device,
    label: &str,
    shader: &wgpu::ShaderModule,
    layout: &wgpu::PipelineLayout,
    [vertex_entry, entry]: [&str; 2],
    targets: &[Option<wgpu::ColorTargetState>],
) -> wgpu::RenderPipeline {
    let fragment = wgpu::FragmentState {
        module: shader,
        entry_point: Some(entry),
        targets,
        compilation_options: wgpu::PipelineCompilationOptions::default(),
    };
    let depth = Some(depth_state(true, wgpu::CompareFunction::Less));
    build(
        device,
        label,
        shader,
        layout,
        vertex_entry,
        Some(fragment),
        depth,
    )
}

fn build(
    device: &wgpu::Device,
    label: &str,
    shader: &wgpu::ShaderModule,
    layout: &wgpu::PipelineLayout,
    vertex_entry: &str,
    fragment: Option<wgpu::FragmentState<'_>>,
    depth: Option<wgpu::DepthStencilState>,
) -> wgpu::RenderPipeline {
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(label),
        layout: Some(layout),
        vertex: wgpu::VertexState {
            module: shader,
            entry_point: Some(vertex_entry),
            buffers: &[Some(wgpu::VertexBufferLayout {
                array_stride: std::mem::size_of::<TerrainPatchRaw>() as u64,
                step_mode: wgpu::VertexStepMode::Instance,
                attributes: &PATCH_ATTRIBUTES,
            })],
            compilation_options: wgpu::PipelineCompilationOptions::default(),
        },
        fragment,
        primitive: mesh_primitive(MeshVariant::PLAIN),
        depth_stencil: depth,
        multisample: wgpu::MultisampleState::default(),
        multiview_mask: None,
        cache: None,
    })
}

/// Appends the patches `scene`'s camera draws of the terrain at `origin`: ranged and morphed from
/// the drawing camera's eye, culled by the cull camera's frustum.
fn terrain_selection_into(
    tree: &TerrainTree,
    origin: Vec3,
    scene: &RenderScene,
    out: &mut Vec<TerrainPatchRaw>,
) {
    let cull = scene.cull_camera.unwrap_or(scene.camera);
    let frustum = Frustum::from_view_proj(cull.projection * cull.view);
    tree.select_into(origin, scene.camera.position, Some(&frustum), out);
}

/// Adds `patches` into the per-level counts.
fn count_levels(counts: &mut [u64], patches: &[TerrainPatchRaw]) {
    for patch in patches {
        counts[patch.cell[2] as usize] += 1;
    }
}

const LEVEL_COUNTERS: [&str; MAX_LEVELS] = [
    "terrain_patches_l0",
    "terrain_patches_l1",
    "terrain_patches_l2",
    "terrain_patches_l3",
    "terrain_patches_l4",
    "terrain_patches_l5",
    "terrain_patches_l6",
    "terrain_patches_l7",
    "terrain_patches_l8",
    "terrain_patches_l9",
];

/// How many of `patches`, selected from `tree`, are not wholly inside the walkable grid of `size`
/// points.
fn far_patches(tree: &TerrainTree, size: [u32; 2], patches: &[TerrainPatchRaw]) -> u64 {
    let offset = tree.offset();
    let outside = |patch: &&TerrainPatchRaw| {
        let span = PATCH_QUADS << patch.cell[2];
        (0..2).any(|axis| {
            let near = patch.cell[axis];
            let far = (near + span).min(tree.size()[axis] - 1);
            near < offset[axis] || far > offset[axis] + size[axis] - 1
        })
    };
    patches.iter().filter(outside).count() as u64
}

/// `terrain_patches_l{k}` for every level, then the totals and, with a far ring, its patches: the
/// first `len` entries of the array.
fn terrain_counters(
    by_level: &[u64],
    far: Option<u64>,
) -> ([(&'static str, u64); MAX_LEVELS + 3], usize) {
    let total: u64 = by_level.iter().sum();
    let triangles = total * 2 * u64::from(PATCH_QUADS * PATCH_QUADS);
    let mut counters = [("", 0); MAX_LEVELS + 3];
    let entries = LEVEL_COUNTERS
        .into_iter()
        .zip(by_level.iter().copied())
        .chain([("terrain_patches", total), ("terrain_triangles", triangles)])
        .chain(far.map(|far| ("terrain_far_patches", far)));
    let mut len = 0;
    for (slot, entry) in counters.iter_mut().zip(entries) {
        *slot = entry;
        len += 1;
    }
    (counters, len)
}

/// Puts the camera's per-level terrain counts on the passes that draw them, those the graph holds.
pub(super) fn set_terrain_counters(graph: &mut RenderGraph, by_level: &[u64], far: Option<u64>) {
    let (counters, len) = terrain_counters(by_level, far);
    for name in [pass::SCENE, pass::PREPASS] {
        graph.set_counters(name, &counters[..len]);
    }
}

/// The per-level counts of `scene`'s terrain, selected on the CPU alone, into `levels`; returns how
/// many levels the camera's tree has and, with a far ring, the ring's patches. `patches` is scratch.
pub(super) fn terrain_counts_into(
    draw: &TerrainDraw,
    scene: &RenderScene,
    patches: &mut Vec<TerrainPatchRaw>,
    levels: &mut [u64; MAX_LEVELS],
) -> (usize, Option<u64>) {
    let tree = draw.camera_tree();
    patches.clear();
    terrain_selection_into(&tree, draw.origin(), scene, patches);
    levels.fill(0);
    count_levels(levels, patches);
    let far = draw.far().map(|_| far_patches(&tree, draw.size(), patches));
    (tree.level_count() as usize, far)
}

/// One frame's terrain, ready to record.
pub(super) struct TerrainFrame {
    bind_groups: TerrainBindGroups,
    instances: wgpu::Buffer,
    indices: wgpu::Buffer,
    index_count: u32,
    /// The camera's patches in the instance buffer.
    pub(super) main: Range<u32>,
    /// Each sun map's patches, the first `maps` of them.
    shadows: [Range<u32>; MAX_SUN_CASCADES as usize],
    maps: usize,
    /// The levels of the camera's tree and of the shadow maps' (the walkable one).
    levels: usize,
    shadow_depth: usize,
    /// With a far ring, the camera's patches reaching outside the walkable square: the camera
    /// ranges then draw through the far pipelines.
    far: Option<u64>,
    main_levels: [u64; MAX_LEVELS],
    shadow_levels: [u64; MAX_LEVELS],
}

impl TerrainFrame {
    /// The patches casting into sun map `map`; empty for a terrain that casts nothing.
    pub(super) fn shadow(&self, map: usize) -> Range<u32> {
        self.shadows[..self.maps]
            .get(map)
            .cloned()
            .unwrap_or_default()
    }

    /// Whether the camera's patches come from the extended tree.
    pub(super) fn has_far(&self) -> bool {
        self.far.is_some()
    }

    /// Draws `patches` of the instance buffer through a camera pipeline, nothing for an empty range.
    /// Groups 0 to 3 are the caller's.
    pub(super) fn draw(
        &self,
        rp: &mut wgpu::RenderPass<'_>,
        pipeline: &wgpu::RenderPipeline,
        patches: Range<u32>,
    ) {
        self.draw_with(rp, pipeline, &self.bind_groups.camera, patches);
    }

    /// [`draw`](TerrainFrame::draw) for the casters' pipeline.
    pub(super) fn draw_casters(
        &self,
        rp: &mut wgpu::RenderPass<'_>,
        pipeline: &wgpu::RenderPipeline,
        patches: Range<u32>,
    ) {
        self.draw_with(rp, pipeline, &self.bind_groups.shadow, patches);
    }

    fn draw_with(
        &self,
        rp: &mut wgpu::RenderPass<'_>,
        pipeline: &wgpu::RenderPipeline,
        bind_group: &wgpu::BindGroup,
        patches: Range<u32>,
    ) {
        if patches.is_empty() {
            return;
        }
        rp.set_pipeline(pipeline);
        rp.set_bind_group(MATERIAL_GROUP, bind_group, &[]);
        rp.set_vertex_buffer(0, self.instances.slice(..));
        rp.set_index_buffer(self.indices.slice(..), wgpu::IndexFormat::Uint16);
        rp.draw_indexed(0..self.index_count, 0, patches);
    }

    /// Puts this frame's terrain counts on the camera's passes and the sun's.
    pub(super) fn set_counters(&self, graph: &mut RenderGraph) {
        set_terrain_counters(graph, &self.main_levels[..self.levels], self.far);
        if self.maps > 0 {
            let (shadow, len) = terrain_counters(&self.shadow_levels[..self.shadow_depth], None);
            graph.set_counters(pass::SHADOW, &shadow[..len]);
        }
    }
}

impl Renderer {
    /// The pipeline drawing `frame`'s camera patches in the pass `kind`.
    pub(super) fn camera_terrain_pipeline(
        &self,
        frame: &TerrainFrame,
        kind: CameraTerrain,
    ) -> &wgpu::RenderPipeline {
        let id = match kind {
            CameraTerrain::Prepass => ShaderId::TerrainPrepass,
            CameraTerrain::Receiver => ShaderId::TerrainReceiver,
            _ => ShaderId::Terrain,
        };
        if !frame.has_far() {
            return match kind {
                CameraTerrain::Prepass | CameraTerrain::Scene | CameraTerrain::Receiver => {
                    self.pipeline(id)
                }
                CameraTerrain::Medium => self.medium_pipeline(id, MeshVariant::PLAIN),
                CameraTerrain::Capture => self.capture_pipeline(id, MeshVariant::PLAIN),
            };
        }
        let far = self.pipelines[id as usize]
            .terrain_far
            .as_ref()
            .expect("a terrain shader has far twins")
            .get(self.gpu.device());
        let twin = "the terrain scene shader has every far twin";
        match kind {
            CameraTerrain::Prepass | CameraTerrain::Scene | CameraTerrain::Receiver => &far.main,
            CameraTerrain::Medium => far.medium.as_ref().expect(twin),
            CameraTerrain::Capture => far.capture.as_ref().expect(twin),
        }
    }

    /// Uploads `scene`'s terrain and selects this frame's patches, the camera's and then those of
    /// each of `sun_maps`; `None` without a terrain. Fails when the device cannot sample the
    /// terrain's maps.
    pub(super) fn prepare_terrain(
        &self,
        scene: &RenderScene,
        sun_maps: &[Mat4],
        reuse_frame_buffers: bool,
    ) -> Result<Option<TerrainFrame>, Diagnostic> {
        let Some(draw) = scene.terrain.as_ref() else {
            return Ok(None);
        };
        let device = self.gpu.device();
        let queue = self.gpu.queue();
        let mut terrain = self.terrain.borrow_mut();
        terrain.prepare(&self.gpu, draw)?;
        terrain.write_params(queue, draw, scene.origin);
        let held = "prepare holds a terrain";
        let mut patches = std::mem::take(&mut terrain.scratch);
        patches.clear();
        let camera = terrain.camera_tree().expect(held);
        terrain_selection_into(camera, draw.origin(), scene, &mut patches);
        let main = 0..patches.len() as u32;
        let levels = camera.level_count() as usize;
        let far = draw
            .far()
            .map(|_| far_patches(camera, draw.size(), &patches));
        let tree = terrain.tree().expect(held);
        let shadow_depth = tree.level_count() as usize;
        let mut main_levels = [0; MAX_LEVELS];
        count_levels(&mut main_levels, &patches);
        let mut shadows: [Range<u32>; MAX_SUN_CASCADES as usize] = Default::default();
        let mut shadow_levels = [0; MAX_LEVELS];
        let maps = if draw.cast_shadows() {
            sun_maps.len()
        } else {
            0
        };
        for (range, &light_space) in shadows.iter_mut().zip(&sun_maps[..maps]) {
            let start = patches.len();
            tree.select_shadow_into(draw.origin(), light_space, &mut patches);
            count_levels(&mut shadow_levels, &patches[start..]);
            *range = start as u32..patches.len() as u32;
        }
        let instances = if reuse_frame_buffers {
            terrain.write_patches(device, queue, &patches)
        } else {
            // A buffer cannot be empty; no range reaches the placeholder.
            let none = [TerrainPatchRaw::zeroed()];
            let data = if patches.is_empty() {
                &none[..]
            } else {
                &patches
            };
            init_buffer(
                device,
                wgpu::BufferUsages::VERTEX,
                bytemuck::cast_slice(data),
            )
        };
        terrain.scratch = patches;
        let bind_groups = terrain
            .bind_groups(
                device,
                [LayoutId::Terrain, LayoutId::TerrainShadow].map(|id| self.layouts.get(id)),
                &self.linear_sampler,
                &self.material_sampler_repeat,
            )
            .expect(held);
        Ok(Some(TerrainFrame {
            bind_groups,
            instances,
            indices: terrain.index_buffer().clone(),
            index_count: terrain.index_count(),
            main,
            shadows,
            maps,
            levels,
            shadow_depth,
            far,
            main_levels,
            shadow_levels,
        }))
    }
}
