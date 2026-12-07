//! Terrain in the `scene` and `prepass` passes: its pipelines, one frame's selection, upload and
//! bind group, the draw, and the work counters both dumps carry. Kept beside `render.rs` rather
//! than in it.

use bytemuck::Zeroable;
use ludion_render_graph::RenderGraph;

use super::{
    HDR_FORMAT, MATERIAL_GROUP, MeshVariant, OUTPUT_FORMAT, Renderer, ShaderPipelines, depth_state,
    init_buffer, mesh_primitive, module,
};
use crate::cull::Frustum;
use crate::graph::pass;
use crate::scene::RenderScene;
use crate::shader_gen;
use crate::terrain::gpu::PATCH_ATTRIBUTES;
use crate::terrain::tree::{TerrainPatchRaw, TerrainTree};
use crate::terrain::{PATCH_QUADS, TerrainDraw};

/// The scene pipeline and its medium-mask twin. The twin writes nothing to `scene_medium`, whose
/// white clear is the whole medium.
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
    let medium = build(device, label, &shader, layout, &medium);
    ShaderPipelines {
        main: build(device, label, &shader, layout, &scene),
        // The mesh variants do not apply to the ground; every slot is the one twin.
        medium: Some(std::array::from_fn(|_| medium.clone())),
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
    build(device, label, &shader, layout, &[normals])
}

fn build(
    device: &wgpu::Device,
    label: &str,
    shader: &wgpu::ShaderModule,
    layout: &wgpu::PipelineLayout,
    targets: &[Option<wgpu::ColorTargetState>],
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
        fragment: Some(wgpu::FragmentState {
            module: shader,
            entry_point: Some("fs_main"),
            targets,
            compilation_options: wgpu::PipelineCompilationOptions::default(),
        }),
        primitive: mesh_primitive(MeshVariant::PLAIN),
        depth_stencil: Some(depth_state(true, wgpu::CompareFunction::Less)),
        multisample: wgpu::MultisampleState::default(),
        multiview_mask: None,
        cache: None,
    })
}

/// The patches one frame of `scene` draws: ranged and morphed from the drawing camera's eye, culled
/// by the cull camera's frustum.
pub(super) fn terrain_selection(tree: &TerrainTree, scene: &RenderScene) -> Vec<TerrainPatchRaw> {
    let cull = scene.cull_camera.unwrap_or(scene.camera);
    let frustum = Frustum::from_view_proj(cull.projection * cull.view);
    tree.select(scene.camera.position, Some(&frustum))
}

/// `terrain_patches_l{k}` for every level, then the totals.
fn terrain_counters(patches: &[TerrainPatchRaw], levels: u32) -> Vec<(String, u64)> {
    let mut counters: Vec<(String, u64)> = (0..levels)
        .map(|level| {
            let count = patches.iter().filter(|p| p.cell[2] == level).count();
            (format!("terrain_patches_l{level}"), count as u64)
        })
        .collect();
    let total = patches.len() as u64;
    let triangles = total * 2 * u64::from(PATCH_QUADS * PATCH_QUADS);
    counters.push(("terrain_patches".into(), total));
    counters.push(("terrain_triangles".into(), triangles));
    counters
}

/// Puts the terrain's counts on the passes that draw it, those the graph holds.
pub(super) fn set_terrain_counters(graph: &mut RenderGraph, counters: &[(String, u64)]) {
    for name in [pass::SCENE, pass::PREPASS] {
        graph.set_counters(name, counters.to_vec());
    }
}

/// The counts of `scene`'s terrain, selected on the CPU alone.
pub(super) fn terrain_counts(draw: &TerrainDraw, scene: &RenderScene) -> Vec<(String, u64)> {
    let tree = TerrainTree::new(draw);
    terrain_counters(&terrain_selection(&tree, scene), tree.level_count())
}

/// One frame's terrain, ready to record.
pub(super) struct TerrainFrame {
    bind_group: wgpu::BindGroup,
    instances: wgpu::Buffer,
    indices: wgpu::Buffer,
    index_count: u32,
    patch_count: u32,
    pub(super) counters: Vec<(String, u64)>,
}

impl TerrainFrame {
    /// Draws the patches. Groups 0 to 3 are the caller's.
    pub(super) fn draw(&self, rp: &mut wgpu::RenderPass<'_>, pipeline: &wgpu::RenderPipeline) {
        rp.set_pipeline(pipeline);
        rp.set_bind_group(MATERIAL_GROUP, &self.bind_group, &[]);
        rp.set_vertex_buffer(0, self.instances.slice(..));
        rp.set_index_buffer(self.indices.slice(..), wgpu::IndexFormat::Uint16);
        rp.draw_indexed(0..self.index_count, 0, 0..self.patch_count);
    }
}

impl Renderer {
    /// Uploads `scene`'s terrain and selects this frame's patches; `None` without a terrain.
    pub(super) fn prepare_terrain(
        &self,
        scene: &RenderScene,
        reuse_frame_buffers: bool,
    ) -> Option<TerrainFrame> {
        let draw = scene.terrain.as_ref()?;
        let device = self.gpu.device();
        let queue = self.gpu.queue();
        let mut terrain = self.terrain.borrow_mut();
        terrain.prepare(device, queue, draw);
        let held = "prepare holds a terrain";
        let tree = terrain.tree().expect(held);
        let patches = terrain_selection(tree, scene);
        let counters = terrain_counters(&patches, tree.level_count());
        let instances = if reuse_frame_buffers {
            terrain.write_patches(device, queue, &patches)
        } else {
            // A buffer cannot be empty; the draw's instance count stays the patches'.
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
        let size = draw.size();
        let spacing = draw.spacing();
        let params = shader_gen::TerrainParams {
            origin: draw.origin().to_array(),
            spacing,
            size,
            half_extent: size.map(|side| (side - 1) as f32 * spacing / 2.0),
            base_color: draw.base_color(),
            roughness: draw.roughness(),
        };
        let params = init_buffer(
            device,
            wgpu::BufferUsages::UNIFORM,
            bytemuck::bytes_of(&params),
        );
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("terrain bind group"),
            layout: self.layouts.get(super::LayoutId::Terrain),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: shader_gen::TERRAIN_BINDING,
                    resource: params.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: shader_gen::TERRAIN_HEIGHT_BINDING,
                    resource: wgpu::BindingResource::TextureView(
                        terrain.height_view().expect(held),
                    ),
                },
                wgpu::BindGroupEntry {
                    binding: shader_gen::TERRAIN_NORMAL_BINDING,
                    resource: wgpu::BindingResource::TextureView(
                        terrain.normal_view().expect(held),
                    ),
                },
                wgpu::BindGroupEntry {
                    binding: shader_gen::TERRAIN_SAMPLER_BINDING,
                    resource: wgpu::BindingResource::Sampler(&self.linear_sampler),
                },
            ],
        });
        Some(TerrainFrame {
            bind_group,
            instances,
            indices: terrain.index_buffer().clone(),
            index_count: terrain.index_count(),
            patch_count: patches.len() as u32,
            counters,
        })
    }
}
