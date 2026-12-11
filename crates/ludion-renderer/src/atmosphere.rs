//! The physical atmosphere's look-up tables, behind the dev-only `LUDION_SPIKE_ATMOSPHERE=1` and
//! `LUDION_SPIKE_CLOUDS` switches (`Plan/volumetric-clouds-and-sky.md`). They depend only on the planet's constants
//! (`shaders/snippets/atmosphere.wgsl`), so they are computed once and never touched again.

use ludion_render_graph::Gpu;

use crate::compute_shader::ComputeShader;
use crate::shader_gen;

const TRANSMITTANCE_SIZE: [u32; 2] = [256, 64];
const MULTISCATTER_SIZE: [u32; 2] = [32, 32];
const AMBIENT_SIZE: [u32; 2] = [32, 32];
const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;

/// The baked tables and the sky pipeline's group 1 over them.
pub(crate) struct Atmosphere {
    transmittance: wgpu::TextureView,
    multiscatter: wgpu::TextureView,
    ambient: wgpu::TextureView,
    bind_group: wgpu::BindGroup,
}

impl Atmosphere {
    /// Computes the tables and binds them to `layout`.
    pub(crate) fn new(gpu: &Gpu, layout: &wgpu::BindGroupLayout) -> Atmosphere {
        let device = gpu.device();
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("atmosphere lut"),
            source: wgpu::ShaderSource::Wgsl(ComputeShader::AtmosphereLut.composed().into()),
        });
        let pipeline = |entry: &str| {
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some(entry),
                layout: None,
                module: &module,
                entry_point: Some(entry),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                cache: None,
            })
        };
        let table = |label: &str, [width, height]: [u32; 2]| {
            device
                .create_texture(&wgpu::TextureDescriptor {
                    label: Some(label),
                    size: wgpu::Extent3d {
                        width,
                        height,
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: FORMAT,
                    usage: wgpu::TextureUsages::STORAGE_BINDING
                        | wgpu::TextureUsages::TEXTURE_BINDING,
                    view_formats: &[],
                })
                .create_view(&wgpu::TextureViewDescriptor::default())
        };
        let transmittance = table("atmosphere transmittance", TRANSMITTANCE_SIZE);
        let multiscatter = table("atmosphere multiscatter", MULTISCATTER_SIZE);
        let ambient = table("atmosphere ambient", AMBIENT_SIZE);
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("atmosphere"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let entry = |binding, view| wgpu::BindGroupEntry {
            binding,
            resource: wgpu::BindingResource::TextureView(view),
        };
        let sampler_entry = |binding| wgpu::BindGroupEntry {
            binding,
            resource: wgpu::BindingResource::Sampler(&sampler),
        };

        let transmittance_pipeline = pipeline("transmittance");
        let multiscatter_pipeline = pipeline("multiscatter");
        let transmittance_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("atmosphere transmittance"),
            layout: &transmittance_pipeline
                .get_bind_group_layout(shader_gen::LUT_TRANSMITTANCE_OUT_GROUP),
            entries: &[entry(
                shader_gen::LUT_TRANSMITTANCE_OUT_BINDING,
                &transmittance,
            )],
        });
        let multiscatter_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("atmosphere multiscatter"),
            layout: &multiscatter_pipeline
                .get_bind_group_layout(shader_gen::LUT_MULTISCATTER_OUT_GROUP),
            entries: &[
                entry(shader_gen::LUT_MULTISCATTER_OUT_BINDING, &multiscatter),
                entry(shader_gen::LUT_TRANSMITTANCE_IN_BINDING, &transmittance),
                sampler_entry(shader_gen::LUT_SAMP_BINDING),
            ],
        });

        let ambient_pipeline = pipeline("ambient");
        let ambient_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("atmosphere ambient"),
            layout: &ambient_pipeline.get_bind_group_layout(shader_gen::LUT_AMBIENT_OUT_GROUP),
            entries: &[
                entry(shader_gen::LUT_AMBIENT_OUT_BINDING, &ambient),
                entry(shader_gen::LUT_TRANSMITTANCE_IN_BINDING, &transmittance),
                entry(shader_gen::LUT_MULTISCATTER_IN_BINDING, &multiscatter),
                sampler_entry(shader_gen::LUT_SAMP_BINDING),
            ],
        });

        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("atmosphere lut"),
        });
        // One pass each: a table samples what the earlier ones wrote.
        for (pipeline, bind, size, workgroup) in [
            (
                &transmittance_pipeline,
                &transmittance_bg,
                TRANSMITTANCE_SIZE,
                shader_gen::ATMOSPHERE_LUT_TRANSMITTANCE_WORKGROUP_SIZE,
            ),
            (
                &multiscatter_pipeline,
                &multiscatter_bg,
                MULTISCATTER_SIZE,
                shader_gen::ATMOSPHERE_LUT_MULTISCATTER_WORKGROUP_SIZE,
            ),
            (
                &ambient_pipeline,
                &ambient_bg,
                AMBIENT_SIZE,
                shader_gen::ATMOSPHERE_LUT_AMBIENT_WORKGROUP_SIZE,
            ),
        ] {
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("atmosphere lut"),
                timestamp_writes: None,
            });
            pass.set_pipeline(pipeline);
            pass.set_bind_group(shader_gen::LUT_TRANSMITTANCE_OUT_GROUP, bind, &[]);
            pass.dispatch_workgroups(
                size[0].div_ceil(workgroup[0]),
                size[1].div_ceil(workgroup[1]),
                1,
            );
        }
        gpu.queue().submit(Some(encoder.finish()));

        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("atmosphere sky"),
            layout,
            entries: &[
                entry(shader_gen::ATMOSPHERE_T_LUT_BINDING, &transmittance),
                entry(shader_gen::ATMOSPHERE_MS_LUT_BINDING, &multiscatter),
                sampler_entry(shader_gen::ATMOSPHERE_SAMP_BINDING),
            ],
        });
        Atmosphere {
            transmittance,
            multiscatter,
            ambient,
            bind_group,
        }
    }

    pub(crate) fn bind_group(&self) -> &wgpu::BindGroup {
        &self.bind_group
    }

    /// The transmittance table, for another pass lit by the same atmosphere.
    #[allow(dead_code, reason = "the cloud evaluation passes light from it")]
    pub(crate) fn transmittance(&self) -> &wgpu::TextureView {
        &self.transmittance
    }

    /// The multi-scatter table.
    #[allow(dead_code, reason = "the cloud evaluation passes light from it")]
    pub(crate) fn multiscatter(&self) -> &wgpu::TextureView {
        &self.multiscatter
    }

    /// The upper hemisphere's mean sky radiance for a unit sun, over (r, mu_sun).
    pub(crate) fn ambient(&self) -> &wgpu::TextureView {
        &self.ambient
    }
}
