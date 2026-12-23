//! The atmosphere sky's ambient and reflection cubes (`shaders/ibl.wgsl`, `sky_source` and below),
//! baked for the exact sun. The key is the bits of every input and no bake of another sun is ever
//! served, so a frame is independent of the suns before it.
//!
//! Mip 0 is marched directly; a small marched cube is mipped and prefiltered into the sharp mips;
//! the irradiance cube and the rough mips sum [`sky_direction`]'s marched directions.

use std::cell::{Cell, RefCell};

use ludion_core::math::glam::Vec3;
use ludion_render_graph::Gpu;

use crate::air::{Air, SKY_DIRECTIONS, sky_direction};
use crate::atmosphere::Atmosphere;
use crate::ibl::{
    cube_texture, cube_view, prefilter_params, sky_colors, source_cube, storage_array_view, uniform,
};
use crate::lobe;
use crate::scene::EnvironmentData;
use crate::shader_gen::{self, SkySun};

/// The face edge of the marched cube the sharp mips filter.
const SOURCE_SIZE: u32 = 64;
/// The irradiance cube's face edge.
const IRRADIANCE_SIZE: u32 = 16;
/// Mips up to this face edge sum the fixed directions instead of filtering the marched cube.
const DIRECTIONS_SIZE: u32 = 16;

fn view(view: &wgpu::TextureView) -> wgpu::BindingResource<'_> {
    wgpu::BindingResource::TextureView(view)
}

/// The sample count of a filtered mip with faces of `size`.
fn filter_samples(size: u32) -> u32 {
    if size >= 64 { 128 } else { 256 }
}

/// The atmosphere a frame's ambient light comes from.
#[derive(Clone, Copy)]
pub(crate) struct AtmosphereSky<'a> {
    /// Unit direction toward the sun.
    pub to_sun: Vec3,
    /// The sun above the air, linear RGB times its intensity.
    pub sun: Vec3,
    pub air: &'a Air,
    pub tables: &'a Atmosphere,
}

/// Appends the bits of every field of `air` to a cache key.
pub(crate) fn air_bytes(air: &Air, bytes: &mut Vec<u8>) {
    // Every field by name, so a new one is a compile error until it enters the key.
    let Air {
        bottom,
        top,
        rayleigh_scattering,
        rayleigh_height,
        mie_scattering,
        mie_extinction,
        mie_height,
        mie_g,
        ozone_absorption,
        ozone_centre,
        ozone_width,
        ground_albedo,
    } = *air;
    let fields = [
        bottom,
        top,
        rayleigh_height,
        mie_scattering,
        mie_extinction,
        mie_height,
        mie_g,
        ozone_centre,
        ozone_width,
        ground_albedo,
    ]
    .into_iter()
    .chain(rayleigh_scattering)
    .chain(ozone_absorption);
    for v in fields {
        bytes.extend_from_slice(&v.to_bits().to_le_bytes());
    }
}

/// The bits of everything a bake reads.
fn bake_key(env: &EnvironmentData, sky: &AtmosphereSky<'_>, specular_size: u32) -> u64 {
    let mut bytes = Vec::with_capacity(192);
    let floats = sky
        .to_sun
        .to_array()
        .into_iter()
        .chain(sky.sun.to_array())
        .chain(env.sky_zenith)
        .chain(env.sky_horizon)
        .chain(env.sky_ground);
    for v in floats {
        bytes.extend_from_slice(&v.to_bits().to_le_bytes());
    }
    air_bytes(sky.air, &mut bytes);
    bytes.extend_from_slice(&specular_size.to_le_bytes());
    ludion_assets::content_hash(&bytes)
}

#[derive(Clone, Copy)]
enum Kernel {
    SkySource,
    Downsample,
    SkyDirs,
    IrradianceDirs,
    PrefilterCube,
    PrefilterDirs,
}

/// One dispatch of a bake, in its own pass.
struct Step {
    kernel: Kernel,
    bind: wgpu::BindGroup,
    groups: [u32; 3],
}

/// The textures of one bake and everything that refills them.
pub(crate) struct Set {
    size: u32,
    key: Option<u64>,
    sun: wgpu::Buffer,
    colors: wgpu::Buffer,
    irradiance: wgpu::Texture,
    specular: wgpu::Texture,
    steps: Vec<Step>,
}

pub(crate) struct SkyBake {
    /// In [`Kernel`] order.
    pipelines: [wgpu::ComputePipeline; 6],
    directions: wgpu::Buffer,
    sampler: wgpu::Sampler,
    /// The main frame's bake, refilled in place.
    main: RefCell<Option<Set>>,
    count: Cell<u64>,
}

impl SkyBake {
    /// Builds the pipelines from `module`, the composed `ibl.wgsl`.
    pub(crate) fn new(device: &wgpu::Device, module: &wgpu::ShaderModule) -> SkyBake {
        let pipelines = [
            "sky_source",
            "downsample",
            "sky_dirs",
            "irradiance_dirs",
            "prefilter_cube",
            "prefilter_dirs",
        ]
        .map(|entry| {
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some(entry),
                layout: None,
                module,
                entry_point: Some(entry),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                cache: None,
            })
        });
        let directions: Vec<[f32; 4]> = (0..SKY_DIRECTIONS)
            .map(|i| sky_direction(i).extend(0.0).to_array())
            .collect();
        use wgpu::util::DeviceExt;
        let directions = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("sky directions"),
            contents: bytemuck::cast_slice(&directions),
            usage: wgpu::BufferUsages::STORAGE,
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("sky source"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            ..Default::default()
        });
        SkyBake {
            pipelines,
            directions,
            sampler,
            main: RefCell::new(None),
            count: Cell::new(0),
        }
    }

    /// The irradiance and specular cube views for this sun, refilled when an input changed. Every
    /// frame shares the one set: a probe capture or a view is submitted before the frame around it
    /// resolves its sky, so a refill cannot change what it drew.
    pub(crate) fn resolve(
        &self,
        gpu: &Gpu,
        env: &EnvironmentData,
        sky: &AtmosphereSky<'_>,
        specular_size: u32,
    ) -> (wgpu::TextureView, wgpu::TextureView) {
        let key = bake_key(env, sky, specular_size);
        let mut main = self.main.borrow_mut();
        if main.as_ref().is_some_and(|set| set.size != specular_size) {
            *main = None;
        }
        let set = main.get_or_insert_with(|| self.set(gpu.device(), sky.tables, specular_size));
        if set.key != Some(key) {
            self.bake(gpu, set, env, sky);
            set.key = Some(key);
        }
        set.views()
    }

    /// Bakes run so far.
    #[cfg(test)]
    pub(crate) fn bake_count(&self) -> u64 {
        self.count.get()
    }

    fn bake(&self, gpu: &Gpu, set: &Set, env: &EnvironmentData, sky: &AtmosphereSky<'_>) {
        let queue = gpu.queue();
        queue.write_buffer(&set.colors, 0, bytemuck::bytes_of(&sky_colors(env)));
        let sun = SkySun {
            direction: sky.to_sun.extend(0.0).to_array(),
            color: sky.sun.extend(0.0).to_array(),
        };
        queue.write_buffer(&set.sun, 0, bytemuck::bytes_of(&sun));
        let mut encoder = gpu
            .device()
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("sky bake"),
            });
        self.record(&mut encoder, set, None);
        queue.submit(Some(encoder.finish()));
        self.count.set(self.count.get() + 1);
    }

    /// Records `set`'s passes; `queries` takes a begin and an end timestamp per pass.
    fn record(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        set: &Set,
        queries: Option<&wgpu::QuerySet>,
    ) {
        for (i, step) in (0u32..).zip(&set.steps) {
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("sky bake"),
                timestamp_writes: queries.map(|query_set| wgpu::ComputePassTimestampWrites {
                    query_set,
                    beginning_of_pass_write_index: Some(2 * i),
                    end_of_pass_write_index: Some(2 * i + 1),
                }),
            });
            pass.set_pipeline(&self.pipelines[step.kernel as usize]);
            pass.set_bind_group(0, &step.bind, &[]);
            let [x, y, z] = step.groups;
            pass.dispatch_workgroups(x, y, z);
        }
    }

    fn set(&self, device: &wgpu::Device, tables: &Atmosphere, specular_size: u32) -> Set {
        let max_lod = lobe::chain_max_lod(specular_size);
        let source = source_cube(device, SOURCE_SIZE);
        let irradiance = cube_texture(device, "sky irradiance", IRRADIANCE_SIZE, 1);
        let specular = cube_texture(device, "sky specular", specular_size, max_lod + 1);
        let buffer = |label, size: usize, usage| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size: size as u64,
                usage,
                mapped_at_creation: false,
            })
        };
        let uniform_dst = wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST;
        let sun = buffer("sky sun", size_of::<SkySun>(), uniform_dst);
        let colors = buffer(
            "sky night colors",
            size_of::<shader_gen::SkyColors>(),
            uniform_dst,
        );
        let radiance = buffer(
            "sky radiance",
            SKY_DIRECTIONS as usize * size_of::<[f32; 4]>(),
            wgpu::BufferUsages::STORAGE,
        );
        let [transmittance, multiscatter] = tables.tables();
        let source_view = cube_view(&source);
        let step =
            |kernel: Kernel, groups: [u32; 3], entries: &[(u32, wgpu::BindingResource<'_>)]| {
                let entries: Vec<_> = entries
                    .iter()
                    .map(|(binding, resource)| wgpu::BindGroupEntry {
                        binding: *binding,
                        resource: resource.clone(),
                    })
                    .collect();
                let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("sky bake"),
                    layout: &self.pipelines[kernel as usize].get_bind_group_layout(0),
                    entries: &entries,
                });
                Step {
                    kernel,
                    bind,
                    groups,
                }
            };
        let cube = |size: u32, [x, y, _]: [u32; 3]| [size.div_ceil(x), size.div_ceil(y), 6];
        let march = |target: &wgpu::Texture| {
            let out = storage_array_view(target, 0, 0);
            step(
                Kernel::SkySource,
                cube(target.width(), shader_gen::IBL_SKY_SOURCE_WORKGROUP_SIZE),
                &[
                    (shader_gen::COLORS_BINDING, colors.as_entire_binding()),
                    (shader_gen::SPECULAR_OUT_BINDING, view(&out)),
                    (shader_gen::SKY_SUN_BINDING, sun.as_entire_binding()),
                    (shader_gen::SKY_T_LUT_BINDING, view(transmittance)),
                    (shader_gen::SKY_MS_LUT_BINDING, view(multiscatter)),
                    (
                        shader_gen::SKY_LUT_SAMP_BINDING,
                        wgpu::BindingResource::Sampler(tables.sampler()),
                    ),
                ],
            )
        };

        let mut steps = vec![march(&source)];
        for mip in 1..source.mip_level_count() {
            let level = |mip| {
                source.create_view(&wgpu::TextureViewDescriptor {
                    dimension: Some(wgpu::TextureViewDimension::D2Array),
                    base_mip_level: mip,
                    mip_level_count: Some(1),
                    ..Default::default()
                })
            };
            let (from, into) = (level(mip - 1), level(mip));
            steps.push(step(
                Kernel::Downsample,
                cube(
                    SOURCE_SIZE >> mip,
                    shader_gen::IBL_DOWNSAMPLE_WORKGROUP_SIZE,
                ),
                &[
                    (shader_gen::DOWNSAMPLE_SRC_BINDING, view(&from)),
                    (shader_gen::DOWNSAMPLE_DST_BINDING, view(&into)),
                ],
            ));
        }
        steps.push(march(&specular));

        let [wide, ..] = shader_gen::IBL_SKY_DIRS_WORKGROUP_SIZE;
        steps.push(step(
            Kernel::SkyDirs,
            [SKY_DIRECTIONS.div_ceil(wide), 1, 1],
            &[
                (shader_gen::COLORS_BINDING, colors.as_entire_binding()),
                (shader_gen::SKY_SUN_BINDING, sun.as_entire_binding()),
                (shader_gen::SKY_T_LUT_BINDING, view(transmittance)),
                (shader_gen::SKY_MS_LUT_BINDING, view(multiscatter)),
                (
                    shader_gen::SKY_LUT_SAMP_BINDING,
                    wgpu::BindingResource::Sampler(tables.sampler()),
                ),
                (
                    shader_gen::SKY_DIRECTIONS_BINDING,
                    self.directions.as_entire_binding(),
                ),
                (
                    shader_gen::SKY_RADIANCE_OUT_BINDING,
                    radiance.as_entire_binding(),
                ),
            ],
        ));
        let out = storage_array_view(&irradiance, 0, 0);
        steps.push(step(
            Kernel::IrradianceDirs,
            cube(
                IRRADIANCE_SIZE,
                shader_gen::IBL_IRRADIANCE_DIRS_WORKGROUP_SIZE,
            ),
            &[
                (shader_gen::IRRADIANCE_OUT_BINDING, view(&out)),
                (
                    shader_gen::SKY_DIRECTIONS_BINDING,
                    self.directions.as_entire_binding(),
                ),
                (
                    shader_gen::SKY_RADIANCE_BINDING,
                    radiance.as_entire_binding(),
                ),
            ],
        ));

        for mip in 1..=max_lod {
            let size = specular_size >> mip;
            let out = storage_array_view(&specular, mip, 0);
            let by_directions = size <= DIRECTIONS_SIZE;
            let samples = if by_directions {
                0
            } else {
                filter_samples(size)
            };
            let params = prefilter_params(
                lobe::mip_roughness(mip, max_lod),
                samples as f32,
                [SOURCE_SIZE as f32, (source.mip_level_count() - 1) as f32],
            );
            let params = uniform(device, "sky prefilter params", bytemuck::bytes_of(&params));
            let mut entries = vec![
                (
                    shader_gen::PREFILTER_PARAMS_BINDING,
                    params.as_entire_binding(),
                ),
                (shader_gen::SPECULAR_OUT_BINDING, view(&out)),
            ];
            let (kernel, workgroup) = if by_directions {
                entries.push((
                    shader_gen::SKY_DIRECTIONS_BINDING,
                    self.directions.as_entire_binding(),
                ));
                entries.push((
                    shader_gen::SKY_RADIANCE_BINDING,
                    radiance.as_entire_binding(),
                ));
                (
                    Kernel::PrefilterDirs,
                    shader_gen::IBL_PREFILTER_DIRS_WORKGROUP_SIZE,
                )
            } else {
                entries.push((shader_gen::SOURCE_CUBE_BINDING, view(&source_view)));
                entries.push((
                    shader_gen::SOURCE_SAMPLER_BINDING,
                    wgpu::BindingResource::Sampler(&self.sampler),
                ));
                (
                    Kernel::PrefilterCube,
                    shader_gen::IBL_PREFILTER_CUBE_WORKGROUP_SIZE,
                )
            };
            steps.push(step(kernel, cube(size, workgroup), &entries));
        }

        Set {
            size: specular_size,
            key: None,
            sun,
            colors,
            irradiance,
            specular,
            steps,
        }
    }
}

impl Set {
    fn views(&self) -> (wgpu::TextureView, wgpu::TextureView) {
        (cube_view(&self.irradiance), cube_view(&self.specular))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ibl::tests::test_env;
    use crate::probe_capture::tests::renderer_or_skip;

    /// The bake's GPU time on the main bake's passes, each sun a new one. Untimed bakes precede each
    /// timed one so that the clocks stay up.
    #[test]
    #[ignore = "bench: run alone on an idle pinned GPU"]
    fn needs_gpu_bench_atmosphere_bake() {
        const WARMUP: u32 = 200;
        const RECORDED: u32 = 300;
        const BALLAST: u32 = 24;
        let Some(r) = renderer_or_skip("the atmosphere bake bench") else {
            return;
        };
        let gpu = r.gpu();
        let device = gpu.device();
        if !device.features().contains(wgpu::Features::TIMESTAMP_QUERY) {
            println!("SKIPPED: this GPU has no timestamp queries");
            return;
        }
        let env = test_env();
        let size = r.ibl_specular_size();
        let bake = r.ibl().sky_bake(device);
        let tables = r.atmosphere_tables();
        let set = bake.set(device, tables, size);
        let count = 2 * set.steps.len() as u32;
        let queries = device.create_query_set(&wgpu::QuerySetDescriptor {
            label: None,
            ty: wgpu::QueryType::Timestamp,
            count,
        });
        let buffer = |usage| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: None,
                size: u64::from(count) * 8,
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

        let (mut hull, mut sum, mut cpu) = (Vec::new(), Vec::new(), Vec::new());
        for i in 0..WARMUP + RECORDED {
            let (sin, cos) = ludion_core::math::sin_cos(i as f32 * 0.826);
            let height = -0.14 + 1.0 * ((i as f32 * 0.618_034) % 1.0);
            let sky = AtmosphereSky {
                to_sun: Vec3::new(cos, height, sin).normalize(),
                sun: Vec3::splat(4.0),
                air: &Air::EARTH,
                tables,
            };
            for _ in 0..BALLAST {
                bake.bake(gpu, &set, &env, &sky);
            }
            wait();
            #[allow(clippy::disallowed_methods)]
            let start = std::time::Instant::now();
            let mut encoder = device.create_command_encoder(&Default::default());
            bake.record(&mut encoder, &set, Some(&queries));
            gpu.queue().submit([encoder.finish()]);
            #[allow(clippy::disallowed_methods)]
            let cpu_ms = start.elapsed().as_secs_f64() * 1e3;
            wait();

            let mut encoder = device.create_command_encoder(&Default::default());
            encoder.resolve_query_set(&queries, 0..count, &resolved, 0);
            encoder.copy_buffer_to_buffer(&resolved, 0, &mapped, 0, u64::from(count) * 8);
            gpu.queue().submit([encoder.finish()]);
            mapped.slice(..).map_async(wgpu::MapMode::Read, |r| {
                r.expect("map");
            });
            wait();
            let stamps: Vec<u64> = mapped
                .slice(..)
                .get_mapped_range()
                .expect("range")
                .chunks_exact(8)
                .map(|c| u64::from_le_bytes(c.try_into().unwrap()))
                .collect();
            mapped.unmap();
            if i >= WARMUP {
                let ms = |a: u64, b: u64| b.saturating_sub(a) as f64 * period / 1e6;
                let first = stamps.iter().step_by(2).copied().min().unwrap();
                let last = stamps.iter().skip(1).step_by(2).copied().max().unwrap();
                hull.push(ms(first, last));
                sum.push(stamps.chunks_exact(2).map(|s| ms(s[0], s[1])).sum::<f64>());
                cpu.push(cpu_ms);
            }
        }
        let stats = |mut v: Vec<f64>| {
            v.sort_by(f64::total_cmp);
            (v[v.len() / 2], v[v.len() * 95 / 100])
        };
        let (hull, sum, cpu) = (stats(hull), stats(sum), stats(cpu));
        println!(
            "atmosphere bake, specular {size}, {} passes, ms (median, p95)",
            set.steps.len()
        );
        println!(
            "  first pass to last {hull:.4?}; sum of passes {sum:.4?}; cpu record+submit {cpu:.4?}"
        );
        assert!(hull.0 <= 0.85, "the bake's median is {:.3} ms", hull.0);
    }
}
