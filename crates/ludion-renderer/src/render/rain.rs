//! The rain draw: one instanced draw of streak quads decoded from the instance index, parameters in one
//! uniform. See `shaders/rain.wgsl` and [`crate::rain`].

use super::{
    CAMERA_GROUP, CasterPipeline, Casters, FrameRecorder, HDR_FORMAT, LIGHTS_GROUP, LayoutId,
    RecordedPass, Renderer, SHADOW_VIEW_BINDING, SHADOW_VIEW_GROUP, SUN_GROUP, ShaderId,
    depth_state, init_buffer, module, premultiplied_blend, shader_gen, skin_bind_group,
};
use crate::cull::Frustum;
use crate::graph::FrameSize;
use crate::lattice::lattice;
use crate::rain::{
    RIPPLE_CELL, RainData, SPLASH_CELL, occlusion_view, rain_cull_margin, rain_draw_per_tile,
    rain_layout, splash_layout, splash_probability, tile_lattice,
};
use crate::scene::RenderScene;
use ludion_core::math::glam::Vec3;

/// Group of the rain's own uniform.
const RAIN_GROUP: u32 = shader_gen::RAIN_GROUP;

/// The frame's rain: the uniform, the occlusion view and the instance count. The bind group is built
/// at record time, once the graph has handed over the occlusion map.
pub(super) struct RainDraw {
    params: wgpu::Buffer,
    occlusion_view: [[f32; 4]; 4],
    occlusion: bool,
    /// Streak instances; the splash instances follow them.
    instances: u32,
    splash_instances: u32,
}

/// What the scene pass needs to wet its surfaces: the occlusion view, the authored wetness and the
/// map's half extent. Present on every frame whose graph schedules the `rain_occlusion` map (the
/// scene pass reads it last), even at `wetness: 0`.
#[derive(Clone, Copy)]
pub(super) struct WetFrame {
    pub(super) view: [[f32; 4]; 4],
    pub(super) wetness: f32,
    pub(super) half_extent: f32,
    /// The `rain_occlusion` debug view: the scene pass tints by the map (`EnvParams.wet.w`).
    pub(super) debug: bool,
    /// `EnvParams.ripple`: game time, the seed's bits, the ground weight and the decal base weight.
    pub(super) ripple: [f32; 4],
    /// `EnvParams.ripple_lattice`: the origin's x and z remainders, then its whole cells' bits.
    pub(super) ripple_lattice: [f32; 4],
}

/// The group-3 flavour a shading bind group is built for.
#[derive(Clone, Copy)]
pub(super) enum WetInput<'a> {
    /// The lit decal pass's layout, which has no map slot: the frame's view and ripple lanes only. The
    /// pass reads the map through its own binding.
    Decal(Option<&'a WetFrame>),
    /// A mesh pipeline's layout: the `rain_occlusion` map and its frame, or none on a frame that is
    /// dry (the fallback depth is bound and the shader's wet branch is never taken).
    Mesh(Option<(&'a wgpu::TextureView, &'a WetFrame)>),
}

impl<'a> WetInput<'a> {
    pub(super) fn frame(self) -> Option<(&'a wgpu::TextureView, &'a WetFrame)> {
        match self {
            WetInput::Mesh(frame) => frame,
            WetInput::Decal(_) => None,
        }
    }

    /// The frame's wet lanes, which the decal layout carries too.
    pub(super) fn wet_frame(self) -> Option<&'a WetFrame> {
        match self {
            WetInput::Mesh(frame) => frame.map(|(_, wet)| wet),
            WetInput::Decal(wet) => wet,
        }
    }
}

impl WetFrame {
    pub(super) fn new(rain: &RainData, camera: Vec3, origin: Vec3, debug: bool) -> Self {
        Self {
            view: occlusion_view(rain, camera, origin).to_cols_array_2d(),
            wetness: rain.wetness,
            half_extent: rain.radius,
            debug,
            ripple: [
                rain.time_s,
                f32::from_bits(rain.seed),
                rain.ripples * 0.3,
                rain.ripples,
            ],
            ripple_lattice: ripple_lattice(origin),
        }
    }
}

/// The [`lattice`] of the ripple cells on the world's x and z, as the shader reads it.
fn ripple_lattice(origin: Vec3) -> [f32; 4] {
    let (x, z) = (
        lattice(origin.x, RIPPLE_CELL),
        lattice(origin.z, RIPPLE_CELL),
    );
    [
        x.1,
        z.1,
        f32::from_bits(x.0 as u32),
        f32::from_bits(z.0 as u32),
    ]
}

impl Renderer {
    /// Uploads the scene's rain, or `None` when it has none or nothing to draw. A wet rain with no
    /// streaks is still built: its occlusion pass must fill the map the surfaces read.
    pub(super) fn build_rain_draw(
        &self,
        scene: &RenderScene,
        size: FrameSize,
        device: &wgpu::Device,
    ) -> Option<RainDraw> {
        let rain = scene.rain.as_ref()?;
        // `rain_density` thins the drawn streaks only: wetness and the occlusion map keep the authored rain.
        let thinned = RainData {
            per_tile: rain_draw_per_tile(rain.per_tile, self.quality_params.rain_density),
            ..*rain
        };
        let layout = rain_layout(&thinned, scene.camera.position, scene.origin);
        let (shift, phase) = tile_lattice(scene.origin, rain.cell);
        let density = self.quality_params.rain_density;
        let splashes = splash_layout(rain, scene.camera.position, density);
        if layout.instances == 0 && splashes.instances == 0 && rain.wetness <= 0.0 {
            return None;
        }
        let occlusion_view =
            occlusion_view(rain, scene.camera.position, scene.origin).to_cols_array_2d();
        let proj_y = scene.camera.projection.y_axis.y.abs().max(1e-6);
        let pixel = 2.0 / (proj_y * size.render.1.max(1) as f32);
        // The matrix of the same scene's camera uniform, so each view culls by its own frustum.
        let cull_planes = Frustum::from_view_proj(scene.depth_view_proj()).planes();
        let culls = cull_planes.iter().all(|p| p.is_finite());
        let splash_x = lattice(scene.origin.x, SPLASH_CELL);
        let splash_z = lattice(scene.origin.z, SPLASH_CELL);
        debug_assert!(
            splash_x.1 == 0.0 && splash_z.1 == 0.0,
            "splash hash takes whole cells only: the origin must stay on the 1024 m grid"
        );
        let params = shader_gen::RainParams {
            base: [layout.base.x, layout.base.y, layout.base.z, 0],
            counts: [layout.n_xz, layout.n_y, layout.per_tile, rain.seed],
            shape: [
                rain.cell,
                rain.time_s,
                rain.radius,
                if rain.lit { 1.0 } else { 0.0 },
            ],
            band: [
                rain.height[0],
                rain.height[1],
                rain.fall_speed[0],
                rain.fall_speed[1],
            ],
            wind: [rain.wind[0], rain.wind[1], rain.wind[2], rain.gust],
            look: [rain.drop_width, rain.streak / 60.0, pixel, rain.medium],
            color: rain.color,
            occ_view: occlusion_view,
            splash_grid: [
                splashes.base.x,
                splashes.base.y,
                splashes.n as i32,
                layout.instances as i32,
            ],
            splash: [splash_probability(rain, density), 0.0, 0.0, 0.0],
            shade: [
                if rain.shadowed { 1.0 } else { 0.0 },
                rain.backlight,
                scene.post.unwrap_or_default().fog_anisotropy,
                0.0,
            ],
            cull_planes: cull_planes.map(|p| p.to_array()),
            cull: [
                rain_cull_margin(rain, pixel),
                if culls { 1.0 } else { 0.0 },
                0.0,
                0.0,
            ],
            hash_tile: [shift.x, shift.y, shift.z, 0],
            hash_splash: [splash_x.0, splash_z.0, 0, 0],
            phase: [phase.x, phase.y, phase.z, 0.0],
        };
        let buffer = init_buffer(
            device,
            wgpu::BufferUsages::UNIFORM,
            bytemuck::bytes_of(&params),
        );
        Some(RainDraw {
            params: buffer,
            occlusion_view,
            occlusion: rain.occlusion,
            instances: layout.instances,
            splash_instances: splashes.instances,
        })
    }
}

impl FrameRecorder<'_> {
    /// The rain's overhead occlusion pass: every shadow caster (statics included) drawn straight down
    /// into the graph's `rain_occlusion` depth map, cleared to 1.0 and stored for the two rain draws.
    /// With `occlusion: false` (or nothing to draw) the map is only cleared, so nothing occludes.
    pub(super) fn record_rain_occlusion(&self, pass: &mut RecordedPass<'_>) {
        let depth_view = pass
            .depth
            .expect("the rain occlusion pass declares a depth attachment");
        let view_bg = self
            .rain_draw
            .as_ref()
            .filter(|draw| draw.occlusion)
            .map(|draw| {
                let buf = init_buffer(
                    pass.device,
                    wgpu::BufferUsages::UNIFORM,
                    bytemuck::bytes_of(&draw.occlusion_view),
                );
                skin_bind_group(
                    pass.device,
                    self.r.layouts.get(LayoutId::ShadowView),
                    SHADOW_VIEW_BINDING,
                    &buf,
                    &self.bone_palette_buf,
                )
            });
        let mut rp = pass.encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("rain_occlusion"),
            color_attachments: &[],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: depth_view,
                depth_ops: Some(wgpu::Operations {
                    load: wgpu::LoadOp::Clear(1.0),
                    store: wgpu::StoreOp::Store,
                }),
                stencil_ops: None,
            }),
            timestamp_writes: pass.timestamp_writes(),
            occlusion_query_set: None,
            multiview_mask: None,
        });
        let Some(view_bg) = view_bg else {
            return;
        };
        let mut bound = CasterPipeline::default();
        rp.set_pipeline(self.caster_pipeline(bound));
        rp.set_bind_group(SHADOW_VIEW_GROUP, &view_bg, &[]);
        self.draw_casters(
            &mut rp,
            |sources| {
                let all = 0..sources.len() as u32;
                std::iter::once(all).collect()
            },
            None,
            &mut bound,
            Casters::Rain,
        );
    }

    /// Draws the rain inside a recording pass: the colour pass when `layer` is `None`, else the
    /// transparent layer of `Some(format)`. `inputs` is the pass's reads, whose last is the
    /// `rain_occlusion` map.
    pub(super) fn record_rain(
        &self,
        rp: &mut wgpu::RenderPass<'_>,
        device: &wgpu::Device,
        inputs: &[&wgpu::TextureView],
        layer: Option<ludion_render_graph::TextureFormat>,
    ) {
        let Some(draw) = &self.rain_draw else {
            return;
        };
        let occlusion = inputs
            .last()
            .expect("a rain frame schedules the occlusion map as its last read");
        let sun_bg = self.transparent_sun_group(device, inputs);
        let params_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("rain bind group"),
            layout: self.r.layouts.get(LayoutId::Rain),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: shader_gen::RAIN_BINDING,
                    resource: draw.params.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: shader_gen::RAIN_OCCLUSION_BINDING,
                    resource: wgpu::BindingResource::TextureView(occlusion),
                },
            ],
        });
        rp.set_pipeline(match layer {
            None => self.r.pipeline(ShaderId::Rain),
            Some(format) => self.r.transparent_depth_pipeline(ShaderId::Rain, format),
        });
        rp.set_bind_group(CAMERA_GROUP, &self.camera_bg, &[]);
        rp.set_bind_group(LIGHTS_GROUP, &self.lights_bg, &[]);
        rp.set_bind_group(SUN_GROUP, &sun_bg, &[]);
        rp.set_bind_group(RAIN_GROUP, &params_bg, &[]);
        rp.draw(0..6, 0..draw.instances);
        if draw.splash_instances > 0 {
            let first = draw.instances;
            rp.draw(0..6, first..first + draw.splash_instances);
        }
    }
}

/// `LessEqual` with no depth write, premultiplied: the particle pass's policy. Two-sided.
pub(super) fn build_rain_pipeline(
    device: &wgpu::Device,
    label: &str,
    src: &str,
    layout: &wgpu::PipelineLayout,
) -> wgpu::RenderPipeline {
    let shader = module(device, label, src);
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(label),
        layout: Some(layout),
        vertex: wgpu::VertexState {
            module: &shader,
            entry_point: Some("vs_main"),
            buffers: &[],
            compilation_options: wgpu::PipelineCompilationOptions::default(),
        },
        fragment: Some(wgpu::FragmentState {
            module: &shader,
            entry_point: Some("fs_main"),
            targets: &[Some(wgpu::ColorTargetState {
                format: HDR_FORMAT,
                blend: Some(premultiplied_blend()),
                write_mask: wgpu::ColorWrites::ALL,
            })],
            compilation_options: wgpu::PipelineCompilationOptions::default(),
        }),
        primitive: wgpu::PrimitiveState::default(),
        depth_stencil: Some(depth_state(false, wgpu::CompareFunction::LessEqual)),
        multisample: wgpu::MultisampleState::default(),
        multiview_mask: None,
        cache: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_origin_grid_has_no_splash_phase() {
        for cells in [-50, -1, 0, 1, 29, 4096] {
            let origin = cells as f32 * 1024.0;
            assert_eq!(lattice(origin, SPLASH_CELL).1, 0.0, "{origin}");
        }
    }
}
