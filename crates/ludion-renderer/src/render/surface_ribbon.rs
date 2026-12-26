//! Surface ribbons in the lit decal pass (`shaders/surface_ribbon.wgsl`).

use super::*;
use crate::cull::{Aabb, Frustum};
use crate::surface_ribbon::{RIBBON_CHUNK_SEGMENTS, chunk_anchor};
use crate::{RIBBON_HALF_HEIGHT, RibbonSample};

/// The ribbon pipelines, in [`ShaderPipelines::lit`] order.
const BASE: usize = 0;
const FINISH: usize = 1;
const COPY: usize = 2;

/// One frame's ribbons; empty exactly when the scene lists none, as the graph schedules them.
#[derive(Default)]
pub(super) struct RibbonDraws {
    frames: Vec<shader_gen::RibbonFrame>,
    /// Each drawn chunk's samples and segment count, in `frames` order.
    chunks: Vec<(wgpu::Buffer, u32)>,
    params: [f32; 4],
}

impl RibbonDraws {
    pub(super) fn is_empty(&self) -> bool {
        self.frames.is_empty()
    }
}

fn point(sample: &RibbonSample, anchor: Vec3) -> shader_gen::RibbonPoint {
    shader_gen::RibbonPoint {
        position: (sample.position - anchor).to_array(),
        strength: sample.strength,
        normal: sample.normal.to_array(),
        _pad0: [0; 4],
    }
}

fn upload(device: &wgpu::Device, chunk: &crate::RibbonChunk) -> (wgpu::Buffer, u32) {
    let anchor = chunk_anchor(chunk);
    let samples = &chunk.samples[..chunk.samples.len().min(RIBBON_CHUNK_SEGMENTS + 1)];
    let ends = samples.first().zip(samples.last());
    let points: Vec<shader_gen::RibbonPoint> = ends
        .into_iter()
        .flat_map(|(first, last)| {
            std::iter::once(chunk.before.as_ref().unwrap_or(first))
                .chain(samples)
                .chain(std::iter::once(chunk.after.as_ref().unwrap_or(last)))
        })
        .map(|sample| point(sample, anchor))
        .collect();
    let buffer = init_buffer(device, wgpu::BufferUsages::STORAGE, &storage_bytes(&points));
    (buffer, samples.len().saturating_sub(1) as u32)
}

impl Renderer {
    /// The frame's ribbons: the chunks its cull view shows, a finished one's samples cached by id
    /// and an open one's uploaded anew.
    pub(super) fn build_ribbon_draws(
        &self,
        scene: &RenderScene,
        device: &wgpu::Device,
        eviction: CacheEviction,
    ) -> RibbonDraws {
        let mut cache = self.ribbon_cache.borrow_mut();
        let listed: HashSet<u64> = scene.surface_ribbons.iter().map(|r| r.chunk.id).collect();
        eviction.retain(&mut cache, |id| listed.contains(id));
        let projection = scene.camera.projection;
        let mut draws = RibbonDraws {
            params: [
                2.0 / projection.y_axis.y.abs(),
                f32::from(projection.w_axis.w != 0.0),
                0.0,
                0.0,
            ],
            ..RibbonDraws::default()
        };
        if scene.surface_ribbons.is_empty() {
            return draws;
        }
        let frustum = Frustum::from_view_proj(scene.cull_view_proj());
        for ribbon in &scene.surface_ribbons {
            let chunk = &ribbon.chunk;
            let pad = Vec3::splat(0.5 * ribbon.width + RIBBON_HALF_HEIGHT);
            let bounds = Aabb {
                min: chunk.min - scene.origin - pad,
                max: chunk.max - scene.origin + pad,
            };
            if self.frustum_culling && !frustum.intersects_aabb(&bounds) {
                continue;
            }
            draws.frames.push(shader_gen::RibbonFrame {
                anchor: (chunk_anchor(chunk) - scene.origin).to_array(),
                width: ribbon.width,
                color: ribbon.color,
                look: [ribbon.roughness.unwrap_or(-1.0), 0.0, 0.0, 0.0],
            });
            draws.chunks.push(if ribbon.open {
                upload(device, chunk)
            } else {
                cache
                    .entry(chunk.id)
                    .or_insert_with(|| {
                        self.count_upload(|u| u.ribbon_chunks += 1);
                        upload(device, chunk)
                    })
                    .clone()
            });
        }
        // The pass's copy draw needs a bind group even when every chunk is out of view.
        if draws.frames.is_empty() {
            draws.frames.push(shader_gen::RibbonFrame::zeroed());
            let empty = init_buffer(
                device,
                wgpu::BufferUsages::STORAGE,
                &storage_bytes::<shader_gen::RibbonPoint>(&[]),
            );
            draws.chunks.push((empty, 0));
        }
        draws
    }
}

/// The bind groups of a frame's ribbons, one per chunk.
pub(super) fn ribbon_bind_groups(
    layout: &wgpu::BindGroupLayout,
    device: &wgpu::Device,
    draws: &RibbonDraws,
    depth: &wgpu::TextureView,
    surface: &wgpu::TextureView,
    inv_view_proj: Mat4,
) -> Vec<wgpu::BindGroup> {
    if draws.is_empty() {
        return Vec::new();
    }
    let params = shader_gen::RibbonParams {
        inv_view_proj: inv_view_proj.to_cols_array_2d(),
        view: draws.params,
    };
    let params = init_buffer(
        device,
        wgpu::BufferUsages::UNIFORM,
        bytemuck::bytes_of(&params),
    );
    let frames = init_buffer(
        device,
        wgpu::BufferUsages::STORAGE,
        &storage_bytes(&draws.frames),
    );
    draws
        .chunks
        .iter()
        .map(|(samples, _)| {
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("surface ribbon bind group"),
                layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: shader_gen::RIBBON_DEPTH_BINDING,
                        resource: wgpu::BindingResource::TextureView(depth),
                    },
                    wgpu::BindGroupEntry {
                        binding: shader_gen::RIBBON_SURFACE_BINDING,
                        resource: wgpu::BindingResource::TextureView(surface),
                    },
                    wgpu::BindGroupEntry {
                        binding: shader_gen::RIBBON_PARAMS_BINDING,
                        resource: params.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: shader_gen::RIBBON_FRAMES_BINDING,
                        resource: frames.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: shader_gen::RIBBON_SAMPLES_BINDING,
                        resource: samples.as_entire_binding(),
                    },
                ],
            })
        })
        .collect()
}

/// The pass's copy, when `pipelines` draw it, then each chunk's base and finish, in list order.
pub(super) fn draw_ribbons(
    rp: &mut wgpu::RenderPass<'_>,
    pipelines: &[wgpu::RenderPipeline],
    draws: &RibbonDraws,
    bind_groups: &[wgpu::BindGroup],
) {
    if let Some(first) = bind_groups.first() {
        rp.set_bind_group(shader_gen::RIBBON_DEPTH_GROUP, first, &[]);
        rp.set_pipeline(&pipelines[COPY]);
        rp.draw(0..3, 0..1);
    }
    for (index, ((_, segments), bind_group)) in draws.chunks.iter().zip(bind_groups).enumerate() {
        rp.set_bind_group(shader_gen::RIBBON_DEPTH_GROUP, bind_group, &[]);
        let first = 36 * index as u32;
        for pipeline in [&pipelines[BASE], &pipelines[FINISH]] {
            rp.set_pipeline(pipeline);
            rp.draw(first..first + 36, 0..*segments);
        }
    }
}
