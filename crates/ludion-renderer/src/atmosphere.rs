//! The physical atmosphere's look-up tables, for a scene whose sky is the atmosphere
//! (`Plan/volumetric-clouds-and-sky.md`). They depend only on the planet's constants
//! (`shaders/snippets/atmosphere.wgsl`), so they are baked once, the first frame the atmosphere sky is
//! drawn, and never touched again. A marched cloud layer under the gradient sky binds 1x1
//! placeholders instead, which its shaders never sample.

use ludion_render_graph::Gpu;

use crate::compute_shader::ComputeShader;
use crate::shader_gen;
use crate::sky_view::SkyView;

const TRANSMITTANCE_SIZE: [u32; 2] = [256, 64];
const MULTISCATTER_SIZE: [u32; 2] = [32, 32];
const AMBIENT_SIZE: [u32; 2] = [32, 32];
const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;

/// The sky pipeline's group 1 over the tables, which the bind group keeps alive, the sky-view table
/// the sky is drawn from, and the ambient table the marched clouds bind.
pub(crate) struct Atmosphere {
    transmittance: wgpu::TextureView,
    multiscatter: wgpu::TextureView,
    sampler: wgpu::Sampler,
    ambient: wgpu::TextureView,
    sky_view: Option<SkyView>,
    bind_group: wgpu::BindGroup,
}

impl Atmosphere {
    /// Computes the tables and binds them, and an unfilled sky-view table, to `layout`.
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
        let written = wgpu::TextureUsages::STORAGE_BINDING | wgpu::TextureUsages::TEXTURE_BINDING;
        let table = |label, size| table(device, label, size, written);
        // Copied out only by a test.
        let transmittance = self::table(
            device,
            "atmosphere transmittance",
            TRANSMITTANCE_SIZE,
            written | wgpu::TextureUsages::COPY_SRC,
        );
        let multiscatter = table("atmosphere multiscatter", MULTISCATTER_SIZE);
        let ambient = table("atmosphere ambient", AMBIENT_SIZE);
        let sampler = sampler(device);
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

        let sky_view = SkyView::new(device, [&transmittance, &multiscatter], &sampler);
        let bind_group = sky_group(device, layout, [&transmittance, sky_view.view()], &sampler);
        Atmosphere {
            transmittance,
            multiscatter,
            sampler,
            ambient,
            sky_view: Some(sky_view),
            bind_group,
        }
    }

    /// The same bindings over 1x1 tables with nothing computed, for a march that samples none of them.
    pub(crate) fn placeholder(gpu: &Gpu, layout: &wgpu::BindGroupLayout) -> Atmosphere {
        let device = gpu.device();
        let empty = |label| table(device, label, [1, 1], wgpu::TextureUsages::TEXTURE_BINDING);
        let transmittance = empty("atmosphere transmittance placeholder");
        let multiscatter = empty("atmosphere multiscatter placeholder");
        let sampler = sampler(device);
        let sky_view = empty("sky view placeholder");
        let bind_group = sky_group(device, layout, [&transmittance, &sky_view], &sampler);
        Atmosphere {
            transmittance,
            multiscatter,
            sampler,
            ambient: empty("atmosphere ambient placeholder"),
            sky_view: None,
            bind_group,
        }
    }

    /// The transmittance table, over (r, mu) as `atmosphere_transmittance_uv` maps them.
    #[cfg(test)]
    pub(crate) fn transmittance(&self) -> &wgpu::Texture {
        self.transmittance.texture()
    }

    /// The transmittance and multi-scatter tables, and the sampler they are read through.
    pub(crate) fn tables(&self) -> [&wgpu::TextureView; 2] {
        [&self.transmittance, &self.multiscatter]
    }

    pub(crate) fn sampler(&self) -> &wgpu::Sampler {
        &self.sampler
    }

    /// The sky-view table; the placeholders have none.
    pub(crate) fn sky_view(&self) -> Option<&SkyView> {
        self.sky_view.as_ref()
    }

    pub(crate) fn bind_group(&self) -> &wgpu::BindGroup {
        &self.bind_group
    }

    /// The upper hemisphere's mean sky radiance for a unit sun, over (r, mu_sun).
    pub(crate) fn ambient(&self) -> &wgpu::TextureView {
        &self.ambient
    }
}

fn table(
    device: &wgpu::Device,
    label: &str,
    [width, height]: [u32; 2],
    usage: wgpu::TextureUsages,
) -> wgpu::TextureView {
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
            usage,
            view_formats: &[],
        })
        .create_view(&wgpu::TextureViewDescriptor::default())
}

fn sampler(device: &wgpu::Device) -> wgpu::Sampler {
    device.create_sampler(&wgpu::SamplerDescriptor {
        label: Some("atmosphere"),
        mag_filter: wgpu::FilterMode::Linear,
        min_filter: wgpu::FilterMode::Linear,
        ..Default::default()
    })
}

/// The sky pipeline's group 1.
fn sky_group(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    [transmittance, sky_view]: [&wgpu::TextureView; 2],
    sampler: &wgpu::Sampler,
) -> wgpu::BindGroup {
    let view = |binding, view| wgpu::BindGroupEntry {
        binding,
        resource: wgpu::BindingResource::TextureView(view),
    };
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("atmosphere sky"),
        layout,
        entries: &[
            view(shader_gen::ATMOSPHERE_T_LUT_BINDING, transmittance),
            view(shader_gen::ATMOSPHERE_SKY_VIEW_BINDING, sky_view),
            wgpu::BindGroupEntry {
                binding: shader_gen::ATMOSPHERE_SAMP_BINDING,
                resource: wgpu::BindingResource::Sampler(sampler),
            },
        ],
    })
}
