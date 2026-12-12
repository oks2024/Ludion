//! The marched clouds' textures and their group 2: the slab a scene draws with `Clouds.mode: slab`, and
//! the volume the dev switch `LUDION_SPIKE_CLOUDS=volume` draws instead (`Plan/volumetric-clouds-and-sky.md`).
//! Both textures depend only on constants, so they are baked once, the first frame a scene asks, and
//! never touched again.

use ludion_render_graph::Gpu;

use crate::clouds::CLOUD_PERIOD;
use crate::compute_shader::ComputeShader;
use crate::shader_gen;

/// Texels across one period of the 2D field, so a base cell is 8 texels.
const COVERAGE_SIZE: u32 = CLOUD_PERIOD * 8;
const DETAIL_SIZE: u32 = 128;
const COVERAGE_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;
const DETAIL_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;

/// Which march draws the cloud layer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CloudMarchKind {
    /// A slab one cloud scale thick above the layer's altitude.
    Slab,
    /// A deep volume standing on the layer's altitude; dev switch only.
    Volume,
}

/// How the march samples the layer.
#[derive(Clone, Copy, Debug)]
pub(crate) struct SlabMarch {
    /// Primary steps along the ray's path through the layer.
    pub(crate) steps: u32,
    /// Offset the march's start by a per-pixel noise.
    pub(crate) jitter: bool,
    /// Steps toward the sun per lit sample.
    pub(crate) light_steps: u32,
    /// Cross empty sky in coarse coverage-only steps; the volume only.
    pub(crate) skip: bool,
}

impl SlabMarch {
    pub(crate) fn default_for(kind: CloudMarchKind) -> SlabMarch {
        let (steps, light_steps) = match kind {
            CloudMarchKind::Slab => (64, 6),
            CloudMarchKind::Volume => (128, 8),
        };
        SlabMarch {
            steps,
            jitter: true,
            light_steps,
            skip: false,
        }
    }
}

/// The sky pipeline's group 2 over the baked noise textures, which the bind group keeps alive.
pub(crate) struct CloudSlab {
    bind_group: wgpu::BindGroup,
    /// The parameters in group 2: rewritten when the quality tier changes the step counts, so the
    /// textures are never baked twice.
    params: wgpu::Buffer,
    atmosphere_sky: bool,
}

impl CloudSlab {
    /// Bakes the textures and binds them to `layout` with the atmosphere's `ambient` table.
    pub(crate) fn new(
        gpu: &Gpu,
        layout: &wgpu::BindGroupLayout,
        ambient: &wgpu::TextureView,
        march: SlabMarch,
        atmosphere_sky: bool,
    ) -> CloudSlab {
        let (coverage, detail) = bake(gpu);
        let sampler = gpu.device().create_sampler(&wgpu::SamplerDescriptor {
            label: Some("cloud slab"),
            address_mode_u: wgpu::AddressMode::Repeat,
            address_mode_v: wgpu::AddressMode::Repeat,
            address_mode_w: wgpu::AddressMode::Repeat,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            ..Default::default()
        });
        let (bind_group, params) = group(
            gpu,
            layout,
            [&coverage, &detail, ambient],
            &sampler,
            march,
            atmosphere_sky,
        );
        CloudSlab {
            bind_group,
            params,
            atmosphere_sky,
        }
    }

    /// Writes new step counts into the parameters.
    pub(crate) fn set_march(&self, gpu: &Gpu, march: SlabMarch) {
        gpu.queue().write_buffer(
            &self.params,
            0,
            bytemuck::cast_slice(&flags(march, self.atmosphere_sky)),
        );
    }

    pub(crate) fn bind_group(&self) -> &wgpu::BindGroup {
        &self.bind_group
    }
}

fn flags(march: SlabMarch, atmosphere_sky: bool) -> [f32; 4] {
    [
        f32::from(u8::from(atmosphere_sky)),
        f32::from(u8::from(march.jitter) + 2 * u8::from(march.skip)),
        march.steps.max(1) as f32,
        march.light_steps.max(1) as f32,
    ]
}

fn group(
    gpu: &Gpu,
    layout: &wgpu::BindGroupLayout,
    [coverage, detail, ambient]: [&wgpu::TextureView; 3],
    sampler: &wgpu::Sampler,
    march: SlabMarch,
    atmosphere_sky: bool,
) -> (wgpu::BindGroup, wgpu::Buffer) {
    let device = gpu.device();
    let flags = flags(march, atmosphere_sky);
    let params = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("cloud slab params"),
        size: std::mem::size_of_val(&flags) as u64,
        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    gpu.queue()
        .write_buffer(&params, 0, bytemuck::cast_slice(&flags));
    let view = |binding, view| wgpu::BindGroupEntry {
        binding,
        resource: wgpu::BindingResource::TextureView(view),
    };
    let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("cloud slab"),
        layout,
        entries: &[
            wgpu::BindGroupEntry {
                binding: shader_gen::SLAB_BINDING,
                resource: params.as_entire_binding(),
            },
            view(shader_gen::SLAB_COVERAGE_BINDING, coverage),
            view(shader_gen::SLAB_DETAIL_BINDING, detail),
            view(shader_gen::SLAB_AMBIENT_BINDING, ambient),
            wgpu::BindGroupEntry {
                binding: shader_gen::SLAB_SAMP_BINDING,
                resource: wgpu::BindingResource::Sampler(sampler),
            },
        ],
    });
    (bind_group, params)
}

/// The coverage field (every mip computed at its own footprint) and the detail noise.
fn bake(gpu: &Gpu) -> (wgpu::TextureView, wgpu::TextureView) {
    let device = gpu.device();
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("cloud bake"),
        source: wgpu::ShaderSource::Wgsl(ComputeShader::CloudBake.composed().into()),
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
    let texture = |label: &str, dimension, size: wgpu::Extent3d, mips, format| {
        device.create_texture(&wgpu::TextureDescriptor {
            label: Some(label),
            size,
            mip_level_count: mips,
            sample_count: 1,
            dimension,
            format,
            usage: wgpu::TextureUsages::STORAGE_BINDING | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        })
    };
    let mips = COVERAGE_SIZE.ilog2() + 1;
    let coverage = texture(
        "cloud coverage",
        wgpu::TextureDimension::D2,
        wgpu::Extent3d {
            width: COVERAGE_SIZE,
            height: COVERAGE_SIZE,
            depth_or_array_layers: 1,
        },
        mips,
        COVERAGE_FORMAT,
    );
    let detail = texture(
        "cloud detail",
        wgpu::TextureDimension::D3,
        wgpu::Extent3d {
            width: DETAIL_SIZE,
            height: DETAIL_SIZE,
            depth_or_array_layers: DETAIL_SIZE,
        },
        1,
        DETAIL_FORMAT,
    );
    let detail = detail.create_view(&wgpu::TextureViewDescriptor::default());

    let coverage_pipeline = pipeline("coverage");
    let detail_pipeline = pipeline("detail");
    let bind = |pipeline: &wgpu::ComputePipeline, group, binding, view: &wgpu::TextureView| {
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("cloud bake"),
            layout: &pipeline.get_bind_group_layout(group),
            entries: &[wgpu::BindGroupEntry {
                binding,
                resource: wgpu::BindingResource::TextureView(view),
            }],
        })
    };

    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
        label: Some("cloud bake"),
    });
    {
        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("cloud bake"),
            timestamp_writes: None,
        });
        let [wx, wy, _] = shader_gen::CLOUD_BAKE_COVERAGE_WORKGROUP_SIZE;
        pass.set_pipeline(&coverage_pipeline);
        for mip in 0..mips {
            let view = coverage.create_view(&wgpu::TextureViewDescriptor {
                base_mip_level: mip,
                mip_level_count: Some(1),
                ..Default::default()
            });
            let bind_group = bind(
                &coverage_pipeline,
                shader_gen::CLOUD_COVERAGE_OUT_GROUP,
                shader_gen::CLOUD_COVERAGE_OUT_BINDING,
                &view,
            );
            let size = COVERAGE_SIZE >> mip;
            pass.set_bind_group(shader_gen::CLOUD_COVERAGE_OUT_GROUP, &bind_group, &[]);
            pass.dispatch_workgroups(size.div_ceil(wx), size.div_ceil(wy), 1);
        }
        let [wx, wy, wz] = shader_gen::CLOUD_BAKE_DETAIL_WORKGROUP_SIZE;
        pass.set_pipeline(&detail_pipeline);
        let bind_group = bind(
            &detail_pipeline,
            shader_gen::CLOUD_DETAIL_OUT_GROUP,
            shader_gen::CLOUD_DETAIL_OUT_BINDING,
            &detail,
        );
        pass.set_bind_group(shader_gen::CLOUD_DETAIL_OUT_GROUP, &bind_group, &[]);
        pass.dispatch_workgroups(
            DETAIL_SIZE.div_ceil(wx),
            DETAIL_SIZE.div_ceil(wy),
            DETAIL_SIZE.div_ceil(wz),
        );
    }
    gpu.queue().submit(Some(encoder.finish()));
    (
        coverage.create_view(&wgpu::TextureViewDescriptor::default()),
        detail,
    )
}
