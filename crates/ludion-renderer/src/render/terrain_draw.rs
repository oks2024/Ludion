//! Terrain in the `scene`, `prepass` and sun `shadow` passes: its pipelines, one frame's selection
//! and upload, the draw, and the work counters the dumps carry. Kept beside `render.rs` rather than
//! in it.

use std::ops::Range;

use bytemuck::Zeroable;
use ludion_core::diagnostics::Diagnostic;
use ludion_core::math::glam::{Mat4, Vec3};
use ludion_render_graph::RenderGraph;

use super::{
    HDR_FORMAT, LayoutId, MATERIAL_GROUP, MeshVariant, OUTPUT_FORMAT, Renderer, ShaderPipelines,
    depth_state, init_buffer, mesh_primitive, module, shadow_depth_state,
};
use crate::cull::Frustum;
use crate::graph::pass;
use crate::quality::MAX_SUN_CASCADES;
use crate::scene::RenderScene;
use crate::terrain::gpu::PATCH_ATTRIBUTES;
use crate::terrain::tree::{MAX_LEVELS, TerrainPatchRaw, TerrainTree};
use crate::terrain::{PATCH_QUADS, TerrainDraw};

/// The scene pipeline with its medium-mask and probe-capture twins. The medium twin writes nothing
/// to `scene_medium`, whose white clear is the whole medium.
pub(super) fn terrain_pipelines(
    device: &wgpu::Device,
    label: &str,
    src: &str,
    layout: &wgpu::PipelineLayout,
) -> ShaderPipelines {
    let shader = module(device, label, src);
    let target = |format, write_mask| {
        Some(wgpu::ColorTargetState {
            format,
            blend: None,
            write_mask,
        })
    };
    let scene = [HDR_FORMAT, HDR_FORMAT, OUTPUT_FORMAT]
        .map(|format| target(format, wgpu::ColorWrites::ALL));
    let mut medium = scene.to_vec();
    medium.push(target(
        wgpu::TextureFormat::R8Unorm,
        wgpu::ColorWrites::empty(),
    ));
    let medium = build_color(device, label, &shader, layout, "fs_main", &medium);
    let capture = [HDR_FORMAT, HDR_FORMAT, OUTPUT_FORMAT, HDR_FORMAT]
        .map(|format| target(format, wgpu::ColorWrites::ALL));
    let capture = build_color(device, label, &shader, layout, "fs_capture", &capture);
    ShaderPipelines {
        main: build_color(device, label, &shader, layout, "fs_main", &scene),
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
    label: &str,
    src: &str,
    layout: &wgpu::PipelineLayout,
) -> wgpu::RenderPipeline {
    let shader = module(device, label, src);
    let normals = Some(wgpu::ColorTargetState {
        format: HDR_FORMAT,
        blend: None,
        write_mask: wgpu::ColorWrites::ALL,
    });
    build_color(device, label, &shader, layout, "fs_main", &[normals])
}

/// The sun's caster: the shadow pipelines' depth state, with no fragment stage.
pub(super) fn build_terrain_shadow_pipeline(
    device: &wgpu::Device,
    label: &str,
    src: &str,
    layout: &wgpu::PipelineLayout,
) -> wgpu::RenderPipeline {
    let shader = module(device, label, src);
    build(device, label, &shader, layout, None, shadow_depth_state())
}

fn build_color(
    device: &wgpu::Device,
    label: &str,
    shader: &wgpu::ShaderModule,
    layout: &wgpu::PipelineLayout,
    entry: &str,
    targets: &[Option<wgpu::ColorTargetState>],
) -> wgpu::RenderPipeline {
    let fragment = wgpu::FragmentState {
        module: shader,
        entry_point: Some(entry),
        targets,
        compilation_options: wgpu::PipelineCompilationOptions::default(),
    };
    let depth = depth_state(true, wgpu::CompareFunction::Less);
    build(device, label, shader, layout, Some(fragment), depth)
}

fn build(
    device: &wgpu::Device,
    label: &str,
    shader: &wgpu::ShaderModule,
    layout: &wgpu::PipelineLayout,
    fragment: Option<wgpu::FragmentState<'_>>,
    depth: wgpu::DepthStencilState,
) -> wgpu::RenderPipeline {
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(label),
        layout: Some(layout),
        vertex: wgpu::VertexState {
            module: shader,
            entry_point: Some("vs_main"),
            buffers: &[Some(wgpu::VertexBufferLayout {
                array_stride: std::mem::size_of::<TerrainPatchRaw>() as u64,
                step_mode: wgpu::VertexStepMode::Instance,
                attributes: &PATCH_ATTRIBUTES,
            })],
            compilation_options: wgpu::PipelineCompilationOptions::default(),
        },
        fragment,
        primitive: mesh_primitive(MeshVariant::PLAIN),
        depth_stencil: Some(depth),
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

/// `terrain_patches_l{k}` for every level, then the totals: the first `len` entries of the array.
fn terrain_counters(by_level: &[u64]) -> ([(&'static str, u64); MAX_LEVELS + 2], usize) {
    let total: u64 = by_level.iter().sum();
    let triangles = total * 2 * u64::from(PATCH_QUADS * PATCH_QUADS);
    let mut counters = [("", 0); MAX_LEVELS + 2];
    let entries = LEVEL_COUNTERS
        .into_iter()
        .zip(by_level.iter().copied())
        .chain([("terrain_patches", total), ("terrain_triangles", triangles)]);
    let mut len = 0;
    for (slot, entry) in counters.iter_mut().zip(entries) {
        *slot = entry;
        len += 1;
    }
    (counters, len)
}

/// Puts the camera's per-level terrain counts on the passes that draw them, those the graph holds.
pub(super) fn set_terrain_counters(graph: &mut RenderGraph, by_level: &[u64]) {
    let (counters, len) = terrain_counters(by_level);
    for name in [pass::SCENE, pass::PREPASS] {
        graph.set_counters(name, &counters[..len]);
    }
}

/// The per-level counts of `scene`'s terrain, selected on the CPU alone, into `levels`; returns how
/// many levels the terrain has. `patches` is scratch.
pub(super) fn terrain_counts_into(
    draw: &TerrainDraw,
    scene: &RenderScene,
    patches: &mut Vec<TerrainPatchRaw>,
    levels: &mut [u64; MAX_LEVELS],
) -> usize {
    let tree = draw.tree();
    patches.clear();
    terrain_selection_into(&tree, draw.origin(), scene, patches);
    levels.fill(0);
    count_levels(levels, patches);
    tree.level_count() as usize
}

/// One frame's terrain, ready to record.
pub(super) struct TerrainFrame {
    bind_group: wgpu::BindGroup,
    instances: wgpu::Buffer,
    indices: wgpu::Buffer,
    index_count: u32,
    /// The camera's patches in the instance buffer.
    pub(super) main: Range<u32>,
    /// Each sun map's patches, the first `maps` of them.
    shadows: [Range<u32>; MAX_SUN_CASCADES as usize],
    maps: usize,
    levels: usize,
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

    /// Draws `patches` of the instance buffer, nothing for an empty range. Groups 0 to 3 are the
    /// caller's.
    pub(super) fn draw(
        &self,
        rp: &mut wgpu::RenderPass<'_>,
        pipeline: &wgpu::RenderPipeline,
        patches: Range<u32>,
    ) {
        if patches.is_empty() {
            return;
        }
        rp.set_pipeline(pipeline);
        rp.set_bind_group(MATERIAL_GROUP, &self.bind_group, &[]);
        rp.set_vertex_buffer(0, self.instances.slice(..));
        rp.set_index_buffer(self.indices.slice(..), wgpu::IndexFormat::Uint16);
        rp.draw_indexed(0..self.index_count, 0, patches);
    }

    /// Puts this frame's terrain counts on the camera's passes and the sun's.
    pub(super) fn set_counters(&self, graph: &mut RenderGraph) {
        set_terrain_counters(graph, &self.main_levels[..self.levels]);
        if self.maps > 0 {
            let (shadow, len) = terrain_counters(&self.shadow_levels[..self.levels]);
            graph.set_counters(pass::SHADOW, &shadow[..len]);
        }
    }
}

impl Renderer {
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
        terrain.write_params(queue, draw);
        let held = "prepare holds a terrain";
        let mut patches = std::mem::take(&mut terrain.scratch);
        patches.clear();
        let tree = terrain.tree().expect(held);
        terrain_selection_into(tree, draw.origin(), scene, &mut patches);
        let main = 0..patches.len() as u32;
        let levels = tree.level_count() as usize;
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
        let bind_group = terrain
            .bind_group(
                device,
                self.layouts.get(LayoutId::Terrain),
                &self.linear_sampler,
                &self.material_sampler_repeat,
            )
            .expect(held);
        Ok(Some(TerrainFrame {
            bind_group,
            instances,
            indices: terrain.index_buffer().clone(),
            index_count: terrain.index_count(),
            main,
            shadows,
            maps,
            levels,
            main_levels,
            shadow_levels,
        }))
    }
}
