//! The drawn sky under the atmosphere: the sky-view table (`sky_view.rs`) against the march it stands
//! in for, and what is drawn over it.

use super::atmosphere_light::probe;
use super::*;
use crate::air::Air;
use crate::scene::{EnvironmentData, ProbeWorld, RenderCamera, RenderViewData, SkyMode, ViewPost};
use crate::{CloudData, CloudMode, NebulaData, StarsData};

const PX: u32 = 128;

/// What a 2 degree disc added over the marched sky, in levels, across its row at `DISC_COLUMNS`,
/// for each sun height in degrees.
const DISC_OVER_THE_MARCH: [(f32, [[i16; 3]; 12]); 3] = [
    (
        21.0,
        [
            [0, 0, 0],
            [55, 45, 30],
            [62, 50, 34],
            [66, 54, 36],
            [69, 56, 38],
            [70, 57, 39],
            [70, 57, 39],
            [68, 55, 38],
            [66, 53, 36],
            [61, 50, 33],
            [52, 43, 28],
            [0, 0, 0],
        ],
    ),
    (
        6.0,
        [
            [0, 0, 0],
            [29, 18, 8],
            [33, 21, 9],
            [36, 23, 10],
            [37, 24, 11],
            [37, 24, 11],
            [36, 24, 11],
            [37, 24, 11],
            [35, 23, 10],
            [32, 21, 9],
            [27, 17, 8],
            [0, 0, 0],
        ],
    ),
    (
        0.0,
        [
            [0, 0, 0],
            [5, 1, 0],
            [5, 2, 0],
            [5, 2, 0],
            [5, 2, 0],
            [6, 2, 0],
            [6, 2, 0],
            [5, 2, 0],
            [5, 2, 0],
            [5, 2, 0],
            [4, 1, 0],
            [0, 0, 0],
        ],
    ),
];
const DISC_COLUMNS: std::ops::RangeInclusive<u32> = 42..=86;

/// What the stars and the nebula added over the marched sky, in levels, at an 8 by 8 grid of pixels.
const FAR_FIELD_OVER_THE_MARCH: [(f32, [[i16; 3]; 64]); 2] = [
    (
        -8.0,
        [
            [108, 97, 99],
            [114, 104, 104],
            [115, 112, 107],
            [117, 115, 109],
            [121, 112, 110],
            [121, 106, 108],
            [117, 101, 104],
            [111, 93, 99],
            [113, 103, 104],
            [120, 112, 110],
            [123, 119, 114],
            [126, 122, 117],
            [129, 120, 117],
            [129, 114, 115],
            [123, 108, 110],
            [114, 101, 104],
            [117, 106, 109],
            [123, 118, 115],
            [129, 124, 120],
            [132, 128, 123],
            [133, 127, 123],
            [132, 121, 120],
            [125, 114, 115],
            [114, 106, 107],
            [117, 108, 111],
            [124, 118, 118],
            [131, 127, 123],
            [134, 131, 127],
            [135, 130, 127],
            [133, 125, 123],
            [125, 116, 117],
            [114, 106, 106],
            [114, 108, 111],
            [121, 118, 118],
            [129, 125, 123],
            [131, 130, 126],
            [134, 128, 127],
            [130, 123, 123],
            [123, 114, 118],
            [113, 107, 110],
            [107, 104, 108],
            [115, 113, 115],
            [120, 120, 120],
            [125, 123, 124],
            [125, 123, 123],
            [121, 118, 120],
            [116, 111, 115],
            [107, 103, 108],
            [98, 97, 107],
            [104, 104, 112],
            [111, 108, 117],
            [114, 111, 120],
            [113, 112, 120],
            [111, 108, 117],
            [104, 102, 112],
            [97, 95, 106],
            [96, 96, 108],
            [102, 102, 113],
            [107, 106, 116],
            [111, 107, 119],
            [111, 107, 119],
            [108, 104, 117],
            [103, 100, 112],
            [96, 95, 107],
        ],
    ),
    (
        -3.0,
        [
            [117, 107, 113],
            [123, 114, 118],
            [125, 123, 121],
            [126, 127, 123],
            [130, 123, 124],
            [131, 117, 122],
            [125, 111, 118],
            [119, 104, 112],
            [122, 113, 118],
            [129, 122, 124],
            [133, 130, 129],
            [135, 134, 130],
            [138, 131, 131],
            [138, 125, 130],
            [132, 118, 124],
            [122, 111, 118],
            [126, 117, 121],
            [132, 128, 128],
            [138, 135, 133],
            [141, 138, 136],
            [143, 137, 137],
            [141, 131, 134],
            [133, 124, 128],
            [123, 116, 120],
            [124, 118, 123],
            [133, 129, 131],
            [139, 138, 136],
            [143, 141, 140],
            [144, 140, 140],
            [141, 135, 137],
            [134, 127, 130],
            [122, 116, 119],
            [120, 117, 123],
            [128, 127, 131],
            [136, 134, 137],
            [138, 139, 140],
            [141, 137, 140],
            [137, 133, 136],
            [130, 123, 130],
            [120, 116, 122],
            [110, 113, 120],
            [119, 121, 127],
            [124, 128, 133],
            [129, 131, 136],
            [129, 131, 136],
            [125, 127, 133],
            [120, 119, 127],
            [110, 111, 120],
            [102, 108, 120],
            [107, 115, 126],
            [113, 120, 131],
            [114, 123, 134],
            [113, 123, 134],
            [113, 119, 131],
            [107, 114, 126],
            [101, 107, 120],
            [106, 106, 120],
            [112, 113, 126],
            [117, 117, 130],
            [121, 118, 133],
            [121, 118, 133],
            [118, 115, 130],
            [113, 111, 126],
            [105, 106, 120],
        ],
    ),
];

/// The direction toward a sun `degrees` above the horizon on the `-Z` side.
pub(super) fn to_sun(degrees: f32) -> Vec3 {
    let (sin, cos) = degrees.to_radians().sin_cos();
    Vec3::new(0.0, sin, -cos)
}

/// An open sky under the atmosphere with a white sun at `sun` degrees, seen from 55 m by a camera
/// raised `pitch` degrees with a vertical field of `fov`.
fn scene(sun: f32, pitch: f32, fov: f32) -> RenderScene {
    let mut scene = RenderScene::empty((PX, PX));
    let eye = Vec3::Y * 55.0;
    let (sp, cp) = pitch.to_radians().sin_cos();
    let forward = Vec3::new(0.0, sp, -cp);
    scene.camera = RenderCamera {
        view: Mat4::look_at_rh(eye, eye + forward, Vec3::new(0.0, cp, sp)),
        projection: Mat4::perspective_rh(fov.to_radians(), 1.0, 0.1, 1000.0),
        position: eye,
    };
    scene.environment = Some(EnvironmentData {
        sky_zenith: [0.02, 0.03, 0.08],
        sky_horizon: [0.05, 0.05, 0.07],
        sky_ground: [0.02; 3],
        sun_disc_size: 0.0,
        sun_disc_intensity: 0.0,
        ambient: [0.0; 3],
        ibl_intensity: 1.0,
    });
    scene.sky = SkyMode::Atmosphere { sun: Vec3::ONE };
    scene.sun = Some(test_sun(-to_sun(sun), Vec3::ONE, 0.005));
    scene.post = Some(exact_post());
    scene
}

fn draw(renderer: &Renderer, scene: &RenderScene) -> Vec<u8> {
    renderer
        .render(scene, FrameSize::native(PX, PX))
        .expect("renders")
        .rgba
}

fn pixel_at(rgba: &[u8], x: u32, y: u32) -> [u8; 3] {
    let i = ((y * PX + x) * 4) as usize;
    [rgba[i], rgba[i + 1], rgba[i + 2]]
}

/// What `with` adds to `without` at `(x, y)`, in levels.
fn added(with: &[u8], without: &[u8], x: u32, y: u32) -> [i16; 3] {
    let i = ((y * PX + x) * 4) as usize;
    std::array::from_fn(|c| i16::from(with[i + c]) - i16::from(without[i + c]))
}

fn worst_of(row: &[[i16; 3]], before: &[[i16; 3]]) -> i16 {
    row.iter()
        .zip(before)
        .flat_map(|(a, b)| (0..3).map(|c| (a[c] - b[c]).abs()))
        .max()
        .unwrap_or(0)
}

/// The marched sky and the table beside it, at each direction of `dirs`: the air under a white sun,
/// no night floor and no disc.
const MARCH: &str = r#"
struct Params {
    // xyz = toward the sun, w = the camera's height in metres
    sun: vec4<f32>,
    // x = the table's horizon angle
    horizon: vec4<f32>,
};
@group(0) @binding(0) var<uniform> params: Params;
@group(0) @binding(1) var t_lut: texture_2d<f32>;
@group(0) @binding(2) var ms_lut: texture_2d<f32>;
@group(0) @binding(3) var samp: sampler;
@group(0) @binding(4) var table: texture_2d<f32>;
@group(0) @binding(5) var<storage, read> dirs: array<vec4<f32>>;
@group(0) @binding(6) var<storage, read_write> values: array<vec4<f32>>;

@compute @workgroup_size(64)
fn main(@builtin(global_invocation_id) id: vec3<u32>) {
    let i = id.x;
    if (i >= arrayLength(&dirs)) {
        return;
    }
    let dir = dirs[i].xyz;
    let cam_r = atmosphere_radius(params.sun.w);
    values[2u * i] = vec4<f32>(atmosphere_background(
        dir, params.sun.w, vec4<f32>(params.sun.xyz, 1.0), vec3<f32>(1.0), t_lut, ms_lut, samp), 1.0);
    values[2u * i + 1u] = sky_view_sky(table, samp, dir, params.sun.xyz, params.horizon.x,
        atmosphere_ground_share(dir.y, cam_r));
}
"#;

pub(super) struct March {
    pipeline: wgpu::ComputePipeline,
}

impl March {
    pub(super) fn new(device: &wgpu::Device) -> March {
        let source = [
            include_str!("../../shaders/snippets/atmosphere.wgsl"),
            include_str!("../../shaders/snippets/sky_view.wgsl"),
            MARCH,
        ]
        .join("\n");
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("march"),
            source: wgpu::ShaderSource::Wgsl(source.into()),
        });
        let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("march"),
            layout: None,
            module: &module,
            entry_point: Some("main"),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
            cache: None,
        });
        March { pipeline }
    }

    /// `(march, table)` rgb for each direction, under a sun toward `sun` seen from `altitude`.
    pub(super) fn read(
        &self,
        renderer: &Renderer,
        sun: Vec3,
        altitude: f32,
        dirs: &[Vec3],
    ) -> Vec<([f32; 3], [f32; 3])> {
        let gpu = renderer.gpu();
        let device = gpu.device();
        let tables = renderer.atmosphere_tables();
        let sky_view = tables.sky_view().expect("a table");
        let horizon = sky_view.resolve(gpu, sun.y, altitude, &Air::EARTH);
        let params = [sun.x, sun.y, sun.z, altitude, horizon, 0.0, 0.0, 0.0];
        let dirs_bytes: Vec<[f32; 4]> = dirs.iter().map(|d| d.extend(0.0).to_array()).collect();
        let out_size = (dirs.len() * 32) as u64;
        let buffer = |size, usage| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("march"),
                size,
                usage,
                mapped_at_creation: false,
            })
        };
        let uniform = buffer(
            32,
            wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        );
        let input = buffer(
            (dirs.len() * 16) as u64,
            wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
        );
        let output = buffer(
            out_size,
            wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
        );
        let mapped = buffer(
            out_size,
            wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        );
        gpu.queue()
            .write_buffer(&uniform, 0, bytemuck::cast_slice(&params));
        gpu.queue()
            .write_buffer(&input, 0, bytemuck::cast_slice(&dirs_bytes));
        let [transmittance, multiscatter] = tables.tables();
        let entry = |binding, resource| wgpu::BindGroupEntry { binding, resource };
        let view = wgpu::BindingResource::TextureView;
        let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("march"),
            layout: &self.pipeline.get_bind_group_layout(0),
            entries: &[
                entry(0, uniform.as_entire_binding()),
                entry(1, view(transmittance)),
                entry(2, view(multiscatter)),
                entry(3, wgpu::BindingResource::Sampler(tables.sampler())),
                entry(4, view(sky_view.view())),
                entry(5, input.as_entire_binding()),
                entry(6, output.as_entire_binding()),
            ],
        });
        let mut encoder =
            device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: None });
        {
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor::default());
            pass.set_pipeline(&self.pipeline);
            pass.set_bind_group(0, &bind, &[]);
            pass.dispatch_workgroups((dirs.len() as u32).div_ceil(64), 1, 1);
        }
        encoder.copy_buffer_to_buffer(&output, 0, &mapped, 0, out_size);
        gpu.queue().submit(Some(encoder.finish()));
        mapped.slice(..).map_async(wgpu::MapMode::Read, |_| {});
        device
            .poll(wgpu::PollType::wait_indefinitely())
            .expect("the device polls");
        let values: Vec<[f32; 4]> = bytemuck::pod_collect_to_vec(
            &mapped.slice(..).get_mapped_range().expect("mapped range"),
        );
        values
            .chunks(2)
            .map(|pair| {
                let rgb = |v: [f32; 4]| [v[0], v[1], v[2]];
                (rgb(pair[0]), rgb(pair[1]))
            })
            .collect()
    }
}

/// The sphere, with more directions about the horizon from `altitude` and about the sun.
pub(super) fn directions(to_sun: Vec3, altitude: f32) -> Vec<Vec3> {
    const GOLDEN: f32 = 2.399_963;
    let unit = |y: f32, azimuth: f32| {
        let flat = (1.0 - y * y).max(0.0).sqrt();
        Vec3::new(flat * azimuth.cos(), y, flat * azimuth.sin())
    };
    let mut dirs: Vec<Vec3> = (0..4096)
        .map(|i| unit(1.0 - 2.0 * (i as f32 + 0.5) / 4096.0, i as f32 * GOLDEN))
        .collect();
    let r = 6360.0 + altitude.max(1.0) * 1e-3;
    let horizon = (-((r - 6360.0) * (r + 6360.0)).sqrt() / r).asin();
    for i in 0..3000 {
        // Within 2 degrees of the horizon.
        let offset = (i as f32 * 0.618_034).fract() * 4.0 - 2.0;
        dirs.push(unit(
            (horizon + offset.to_radians()).sin(),
            i as f32 * GOLDEN,
        ));
    }
    let side = to_sun.any_orthonormal_vector();
    let other = to_sun.cross(side);
    for i in 0..1000 {
        // Within 10 degrees of the sun.
        let angle = 10.0_f32.to_radians() * ((i as f32 + 0.5) / 1000.0).sqrt();
        let (sin, cos) = (i as f32 * GOLDEN).sin_cos();
        dirs.push(to_sun * angle.cos() + (side * cos + other * sin) * angle.sin());
    }
    dirs
}

/// `radiance` of a white sun as the frame shows it: a sun of 2.5 at exposure 0.75 under ACES, in
/// sRGB levels.
pub(super) fn shown(radiance: f32) -> f32 {
    let x = radiance * 2.5 * 0.75;
    let toned = (x * (2.51 * x + 0.03)) / (x * (2.43 * x + 0.59) + 0.14);
    srgb8_from_linear(toned.clamp(0.0, 1.0))
}

#[test]
fn needs_gpu_the_table_holds_the_marched_sky() {
    let Some(renderer) = skip_or_renderer("table_holds_the_march") else {
        return;
    };
    let march = March::new(renderer.gpu().device());
    let mut overall = 0.0_f32;
    for sun in [60.0, 21.0, 6.0, 1.0, 0.0, -1.0, -3.0, -8.0] {
        // Above the horizon, then below it.
        let mut worst = [(0.0_f32, String::new()), (0.0, String::new())];
        for altitude in [1.0, 55.0, 1000.0, 3000.0] {
            let dirs = directions(to_sun(sun), altitude);
            let values = march.read(&renderer, to_sun(sun), altitude, &dirs);
            let r = 6360.0 + altitude * 1e-3;
            let horizon = -((r - 6360.0) * (r + 6360.0)).sqrt() / r;
            for (dir, (marched, table)) in dirs.iter().zip(values) {
                let gap = (0..3)
                    .map(|c| (shown(marched[c]) - shown(table[c])).abs())
                    .fold(0.0, f32::max);
                assert!(marched.iter().chain(&table).all(|v| v.is_finite()), "{dir}");
                let side = usize::from(dir.y < horizon);
                if gap > worst[side].0 {
                    worst[side] = (
                        gap,
                        format!(
                            "{altitude} m, elevation {:.3}, azimuth from the sun {:.1}",
                            dir.y.asin().to_degrees(),
                            dir.x.atan2(-dir.z).to_degrees()
                        ),
                    );
                }
            }
        }
        let [(above, at_above), (below, at_below)] = worst;
        println!(
            "table against march, sun {sun}: above {above:.3} levels ({at_above}), below \
             {below:.3} ({at_below})"
        );
        overall = overall.max(above).max(below);
    }
    assert!(overall <= 1.0, "{overall} levels");
}

/// Straight up and straight down, where the azimuth vanishes: no point and no star shape.
#[test]
fn needs_gpu_the_zenith_and_the_nadir_are_smooth() {
    let Some(renderer) = skip_or_renderer("zenith_and_nadir") else {
        return;
    };
    for sun in [60.0, 6.0, 1.0] {
        for pitch in [90.0, -90.0] {
            let frame = draw(&renderer, &scene(sun, pitch, 60.0));
            let mut worst = 0;
            for y in 0..PX {
                for x in 0..PX {
                    let here = pixel_at(&frame, x, y);
                    if x + 1 < PX {
                        worst = worst.max(channel_gap(here, pixel_at(&frame, x + 1, y)));
                    }
                    if y + 1 < PX {
                        worst = worst.max(channel_gap(here, pixel_at(&frame, x, y + 1)));
                    }
                }
            }
            println!("pitch {pitch}, sun {sun}: neighbours {worst} levels apart");
            assert!(worst <= 2, "pitch {pitch}, sun {sun}: {worst}");
        }
    }
}

#[test]
fn needs_gpu_a_clear_layer_leaves_the_atmosphere_sky() {
    let Some(renderer) = skip_or_renderer("clear_layer_over_the_table") else {
        return;
    };
    let bare = scene(6.0, 10.0, 60.0);
    let want = draw(&renderer, &bare);
    for mode in [CloudMode::Flat, CloudMode::Slab] {
        let mut clear = bare.clone();
        clear.clouds = Some(CloudData {
            offset: [0.0; 2],
            inv_scale: 1.0 / 400.0,
            cover: 0.0,
            softness: 1.0,
            altitude: 1000.0,
            color: [0.45, 0.46, 0.48],
            shadow: 1.0,
            mode,
        });
        assert!(draw(&renderer, &clear) == want, "{mode:?}");
    }
}

/// A view at another altitude and a probe's capture refill the table; the frame takes its own back.
#[test]
fn needs_gpu_views_and_probes_leave_the_frames_drawn_sky() {
    let Some(renderer) = skip_or_renderer("views_and_probes_over_the_table") else {
        return;
    };
    let plain = scene(21.0, 10.0, 60.0);
    let want = draw(&renderer, &plain);
    let mut watched = plain.clone();
    let eye = Vec3::Y * 1000.0;
    watched.views = vec![RenderViewData {
        name: "feed".into(),
        size: (PX, PX),
        camera: RenderCamera {
            view: Mat4::look_at_rh(eye, eye + Vec3::X, Vec3::Y),
            position: eye,
            ..plain.camera
        },
        layers: u32::MAX,
        lights: u32::MAX,
        sun: true,
        background: None,
        unlit: false,
        fog: true,
        post: ViewPost::Scene,
        screen_effects: Vec::new(),
    }];
    // Far above anything the camera sees.
    watched.probes = vec![probe(Vec3::Y * 500.0, 1.0)];
    watched.probe_world = Some(ProbeWorld::new(scene(3.0, 0.0, 60.0)));
    renderer.render_view(&watched, 0).expect("view");
    assert!(draw(&renderer, &watched) == want);
    assert!(draw(&renderer, &watched) == want);
}

/// A 2 degree disc adds to the row through its centre what it added over the marched sky.
#[test]
fn needs_gpu_the_disc_is_what_it_was_over_the_march() {
    let Some(renderer) = skip_or_renderer("disc_over_the_table") else {
        return;
    };
    for (sun, before) in DISC_OVER_THE_MARCH {
        let bare = scene(sun, sun, 6.0);
        let mut disc = bare.clone();
        let environment = disc.environment.as_mut().expect("environment");
        (environment.sun_disc_size, environment.sun_disc_intensity) = (2.0, 0.4);
        let (with, without) = (draw(&renderer, &disc), draw(&renderer, &bare));
        let row: Vec<[i16; 3]> = DISC_COLUMNS
            .step_by(4)
            .map(|x| added(&with, &without, x, PX / 2))
            .collect();
        let worst = worst_of(&row, &before);
        println!("disc, sun {sun}: {worst} levels from the march's, {row:?}");
        assert!(worst <= 1, "sun {sun}: {worst}");
    }
}

/// The stars and the nebula add what they added over the marched sky.
#[test]
fn needs_gpu_the_far_field_is_what_it_was_over_the_march() {
    let Some(renderer) = skip_or_renderer("far_field_over_the_table") else {
        return;
    };
    for (sun, before) in FAR_FIELD_OVER_THE_MARCH {
        let bare = scene(sun, 20.0, 60.0);
        let mut starry = bare.clone();
        starry.stars = Some(StarsData {
            seed: 7,
            density: 1.0,
            brightness: 2.0,
            tint_variation: 0.5,
        });
        starry.nebula = Some(NebulaData {
            seed: 3,
            colors: [[0.1, 0.02, 0.16], [0.02, 0.08, 0.14]],
            coverage: 0.6,
            scale: 50.0,
        });
        let (with, without) = (draw(&renderer, &starry), draw(&renderer, &bare));
        let row: Vec<[i16; 3]> = (0..8)
            .flat_map(|j| (0..8).map(move |i| (8 + 16 * i, 8 + 16 * j)))
            .map(|(x, y)| added(&with, &without, x, y))
            .collect();
        let worst = worst_of(&row, &before);
        println!("far field, sun {sun}: {worst} levels from the march's");
        assert!(worst <= 1, "sun {sun}: {worst}");
    }
}
