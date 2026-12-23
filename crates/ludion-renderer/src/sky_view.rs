//! The sky-view table (`atmosphere_lut.wgsl`'s `sky_view`): the air's light by azimuth from the sun
//! and elevation from the horizon, at the camera's altitude. The atmosphere sky is drawn from it and
//! the haze reads it. The sun's heading and colour are applied when it is read, so the key is the
//! sun's height, the altitude's radius and the air, bit for bit, and no table of another key is
//! served.

use std::cell::Cell;

use ludion_core::math::glam::Vec3;
use ludion_render_graph::Gpu;

use crate::air::Air;
use crate::compute_shader::ComputeShader;
use crate::shader_gen::{self, SkyViewParams};
use crate::sky_bake::air_bytes;

/// `SKY_VIEW_SIZE` of `sky_view.wgsl`: the sky's rows over the ground block's.
const SIZE: [u32; 2] = [192, 162];

/// What the composite binds to read the table this frame.
pub(crate) struct Haze {
    pub view: wgpu::TextureView,
    /// The sun above the air, linear RGB times its intensity.
    pub sun: Vec3,
    /// Unit direction toward the sun.
    pub to_sun: Vec3,
    /// The horizon's angle from the table's altitude, the one it was filled with.
    pub horizon: f32,
}

pub(crate) struct SkyView {
    pipeline: wgpu::ComputePipeline,
    bind: wgpu::BindGroup,
    params: wgpu::Buffer,
    view: wgpu::TextureView,
    key: Cell<Option<u64>>,
    count: Cell<u64>,
}

impl SkyView {
    /// A table filled from the air's transmittance and multi-scatter tables, read through `sampler`.
    pub(crate) fn new(
        device: &wgpu::Device,
        [transmittance, multiscatter]: [&wgpu::TextureView; 2],
        sampler: &wgpu::Sampler,
    ) -> SkyView {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("sky view"),
            source: wgpu::ShaderSource::Wgsl(ComputeShader::AtmosphereLut.composed().into()),
        });
        let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("sky view"),
            layout: None,
            module: &module,
            entry_point: Some("sky_view"),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
            cache: None,
        });
        let usage = wgpu::TextureUsages::STORAGE_BINDING | wgpu::TextureUsages::TEXTURE_BINDING;
        // Copied out only by a test.
        #[cfg(test)]
        let usage = usage | wgpu::TextureUsages::COPY_SRC;
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("sky view"),
            size: wgpu::Extent3d {
                width: SIZE[0],
                height: SIZE[1],
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba16Float,
            usage,
            view_formats: &[],
        });
        let params = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("sky view params"),
            size: size_of::<SkyViewParams>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let out = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let entry = |binding, resource| wgpu::BindGroupEntry { binding, resource };
        let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("sky view"),
            layout: &pipeline.get_bind_group_layout(shader_gen::SKY_VIEW_OUT_GROUP),
            entries: &[
                entry(
                    shader_gen::SKY_VIEW_OUT_BINDING,
                    wgpu::BindingResource::TextureView(&out),
                ),
                entry(
                    shader_gen::SKY_VIEW_PARAMS_BINDING,
                    params.as_entire_binding(),
                ),
                entry(
                    shader_gen::LUT_TRANSMITTANCE_IN_BINDING,
                    wgpu::BindingResource::TextureView(transmittance),
                ),
                entry(
                    shader_gen::LUT_MULTISCATTER_IN_BINDING,
                    wgpu::BindingResource::TextureView(multiscatter),
                ),
                entry(
                    shader_gen::LUT_SAMP_BINDING,
                    wgpu::BindingResource::Sampler(sampler),
                ),
            ],
        });
        SkyView {
            pipeline,
            bind,
            params,
            view: out,
            key: Cell::new(None),
            count: Cell::new(0),
        }
    }

    pub(crate) fn view(&self) -> &wgpu::TextureView {
        &self.view
    }

    /// The table for a sun of height `to_sun_y` seen from `altitude` metres above the planet's
    /// surface, refilled when an input changed, with the horizon's angle there. Every frame shares
    /// the one table: a secondary view is submitted before the frame around it resolves its own.
    pub(crate) fn resolve(&self, gpu: &Gpu, to_sun_y: f32, altitude: f32, air: &Air) -> f32 {
        // `atmosphere_radius` and `atmosphere_horizon` in the shader's own precision, so the haze
        // uses the same rounded radius as the drawn sky.
        let bottom = air.bottom as f32;
        let r = bottom + altitude.max(1.0) * 1e-3;
        let horizon = (-((r - bottom) * (r + bottom)).max(0.0).sqrt() / r).asin();
        let mut bytes = Vec::with_capacity(160);
        bytes.extend_from_slice(&to_sun_y.to_bits().to_le_bytes());
        bytes.extend_from_slice(&r.to_bits().to_le_bytes());
        air_bytes(air, &mut bytes);
        let key = ludion_assets::content_hash(&bytes);
        if self.key.get() != Some(key) {
            self.fill(
                gpu,
                &SkyViewParams {
                    sun_y: to_sun_y,
                    radius: r,
                    horizon,
                    pad: 0.0,
                },
            );
            self.key.set(Some(key));
        }
        horizon
    }

    fn fill(&self, gpu: &Gpu, params: &SkyViewParams) {
        let queue = gpu.queue();
        queue.write_buffer(&self.params, 0, bytemuck::bytes_of(params));
        let mut encoder = gpu
            .device()
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("sky view"),
            });
        self.record(&mut encoder, None);
        queue.submit(Some(encoder.finish()));
        self.count.set(self.count.get() + 1);
    }

    fn record(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        timestamps: Option<wgpu::ComputePassTimestampWrites<'_>>,
    ) {
        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("sky view"),
            timestamp_writes: timestamps,
        });
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(shader_gen::SKY_VIEW_OUT_GROUP, &self.bind, &[]);
        let [x, y, _] = shader_gen::ATMOSPHERE_LUT_SKY_VIEW_WORKGROUP_SIZE;
        pass.dispatch_workgroups(SIZE[0].div_ceil(x), SIZE[1].div_ceil(y), 1);
    }

    /// Fills run so far.
    #[cfg(test)]
    pub(crate) fn count(&self) -> u64 {
        self.count.get()
    }

    #[cfg(test)]
    pub(crate) fn texture(&self) -> &wgpu::Texture {
        self.view.texture()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::probe_capture::tests::renderer_or_skip;

    #[test]
    fn the_size_is_the_shaders() {
        let wgsl = include_str!("shaders/snippets/sky_view.wgsl");
        for line in [
            format!(
                "const SKY_VIEW_SIZE: vec2<f32> = vec2<f32>({}.0, {}.0);",
                SIZE[0], SIZE[1]
            ),
            "const SKY_VIEW_ROWS: f32 = 108.0;".to_string(),
        ] {
            assert!(wgsl.contains(&line), "{line}");
        }
    }

    /// The fill's GPU time over many suns. Untimed fills precede each timed one so that the clocks
    /// stay up.
    #[test]
    #[ignore = "bench: run alone on an idle pinned GPU"]
    fn needs_gpu_bench_sky_view() {
        const WARMUP: u32 = 200;
        const RECORDED: u32 = 300;
        const BALLAST: u32 = 24;
        let Some(r) = renderer_or_skip("the sky view bench") else {
            return;
        };
        let gpu = r.gpu();
        let device = gpu.device();
        if !device.features().contains(wgpu::Features::TIMESTAMP_QUERY) {
            println!("SKIPPED: this GPU has no timestamp queries");
            return;
        }
        let tables = r.atmosphere_tables();
        let table = SkyView::new(device, tables.tables(), tables.sampler());
        let queries = device.create_query_set(&wgpu::QuerySetDescriptor {
            label: None,
            ty: wgpu::QueryType::Timestamp,
            count: 2,
        });
        let buffer = |usage| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: None,
                size: 16,
                usage,
                mapped_at_creation: false,
            })
        };
        let resolved = buffer(wgpu::BufferUsages::QUERY_RESOLVE | wgpu::BufferUsages::COPY_SRC);
        let mapped = buffer(wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ);
        let wait = || {
            device
                .poll(wgpu::PollType::wait_indefinitely())
                .expect("poll");
        };
        let period = f64::from(gpu.queue().get_timestamp_period());

        let mut ms = Vec::new();
        for i in 0..WARMUP + RECORDED {
            let height = -0.14 + 1.0 * ((i as f32 * 0.618_034) % 1.0);
            for ballast in 0..BALLAST {
                table.resolve(gpu, height + 1e-4 * ballast as f32, 55.0, &Air::EARTH);
            }
            wait();
            // The last ballast left these params; a timed fill repeats its dispatch.
            let mut encoder =
                device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: None });
            table.record(
                &mut encoder,
                Some(wgpu::ComputePassTimestampWrites {
                    query_set: &queries,
                    beginning_of_pass_write_index: Some(0),
                    end_of_pass_write_index: Some(1),
                }),
            );
            encoder.resolve_query_set(&queries, 0..2, &resolved, 0);
            encoder.copy_buffer_to_buffer(&resolved, 0, &mapped, 0, 16);
            gpu.queue().submit(Some(encoder.finish()));
            mapped.slice(..).map_async(wgpu::MapMode::Read, |_| {});
            wait();
            let ticks: Vec<u64> = bytemuck::pod_collect_to_vec(
                &mapped.slice(..).get_mapped_range().expect("mapped range"),
            );
            mapped.unmap();
            if i >= WARMUP {
                ms.push((ticks[1] - ticks[0]) as f64 * period * 1e-6);
            }
        }
        ms.sort_by(f64::total_cmp);
        let at = |q: f64| ms[((ms.len() - 1) as f64 * q) as usize];
        println!(
            "sky view fill, {RECORDED} runs: median {:.4} ms, p90 {:.4} ms, max {:.4} ms",
            at(0.5),
            at(0.9),
            at(1.0)
        );
        assert!(at(0.5) <= 0.05, "{} ms", at(0.5));
    }
}
