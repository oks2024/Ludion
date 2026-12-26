//! The motion-blur recorders: the velocity target (the camera's motion rebuilt from `scene_depth`,
//! then the moving meshes redrawn over it) and the gather along it.

use ludion_core::math::glam::{Mat4, Vec3};

use super::{FrameRecorder, LayoutId, RecordedPass, ShaderId, init_buffer, storage_bytes};
use crate::graph::FrameSize;
use crate::motion::CameraMotion;
use crate::scene::RenderScene;
use crate::shader_gen;

/// The frame's motion, resolved to what the two passes upload.
pub(super) struct MotionFrame {
    /// `None` on a cut: the velocity target stays cleared, so nothing blurs.
    moved: Option<Moved>,
    blur: shader_gen::MotionBlurParams,
}

struct Moved {
    camera: shader_gen::VelocityCamera,
    /// The moving meshes' `scene.meshes` indices, ascending, viewmodel ones left out.
    listed: Vec<u32>,
    /// Current world space to previous clip space, parallel to `listed`.
    motions: Vec<[[f32; 4]; 4]>,
}

impl MotionFrame {
    /// `scene.motion` must be `Some`: the graph schedules the passes for nothing else.
    pub(super) fn new(scene: &RenderScene, size: FrameSize) -> Self {
        let motion = scene
            .motion
            .as_ref()
            .expect("motion blur is only scheduled for a scene that moves");
        let view_proj = scene.depth_view_proj();
        let moved = motion.camera.map(|step| {
            let previous = step.previous_view_proj(&scene.camera);
            let inverse = view_proj.inverse();
            // The sky sees the camera turn and zoom, never travel.
            let turned = CameraMotion {
                shift: Vec3::ZERO,
                ..step
            };
            let orthographic = scene.camera.projection.z_axis.w == 0.0;
            let far = if orthographic {
                Mat4::IDENTITY
            } else {
                turned.previous_view_proj(&scene.camera) * inverse
            };
            let (listed, motions) = motion
                .meshes
                .iter()
                .filter_map(|m| {
                    let mesh = scene.meshes.get(m.mesh as usize)?;
                    let map = previous * m.to_previous(mesh.model);
                    (!mesh.viewmodel).then(|| (m.mesh, map.to_cols_array_2d()))
                })
                .unzip();
            Moved {
                camera: shader_gen::VelocityCamera {
                    reproject: (previous * inverse).to_cols_array_2d(),
                    reproject_far: far.to_cols_array_2d(),
                },
                listed,
                motions,
            }
        });
        // Depth to view distance: the inverse projection as `scene_depth` was written with it.
        let unproject = (view_proj * scene.camera.view.inverse()).inverse();
        let (width, height) = size.render;
        let blur = shader_gen::MotionBlurParams {
            aspect: width as f32 / height as f32,
            shutter: motion.shutter,
            max_streak: motion.max_streak,
            samples: motion.samples.clamp(2, 64),
            texel: 1.0 / height as f32,
            viewmodel_slice: scene.viewmodel.as_ref().map_or(0.0, |v| v.depth_slice),
            pad0: 0.0,
            pad1: 0.0,
            view_z: [
                unproject.z_axis.z,
                unproject.w_axis.z,
                unproject.z_axis.w,
                unproject.w_axis.w,
            ],
        };
        Self { moved, blur }
    }
}

impl FrameRecorder<'_> {
    /// The velocity target, cleared to no motion: the camera's from `scene_depth` (its one read),
    /// then each moving mesh over it.
    pub(super) fn record_velocity(&self, pass: &mut RecordedPass<'_>) {
        let moved = self
            .motion
            .as_ref()
            .expect("the velocity pass is only scheduled with motion")
            .moved
            .as_ref();
        let Some(moved) = moved else {
            drop(pass.begin_clear(wgpu::Color::TRANSPARENT));
            return;
        };
        let uniform = init_buffer(
            pass.device,
            wgpu::BufferUsages::UNIFORM,
            bytemuck::bytes_of(&moved.camera),
        );
        let camera_bg = pass.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("camera velocity bind group"),
            layout: self.r.layouts.get(LayoutId::VelocityCamera),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: shader_gen::VEL_CAMERA_DEPTH_BINDING,
                    resource: wgpu::BindingResource::TextureView(pass.inputs[0]),
                },
                wgpu::BindGroupEntry {
                    binding: shader_gen::VEL_CAMERA_BINDING,
                    resource: uniform.as_entire_binding(),
                },
            ],
        });
        let motions = init_buffer(
            pass.device,
            wgpu::BufferUsages::STORAGE,
            &storage_bytes(&moved.motions),
        );
        let ranks: Vec<u32> = (0..moved.listed.len() as u32).collect();
        let draw_bgs = self.listed_bind_groups(
            pass,
            &moved.listed,
            &ranks,
            self.r.layouts.get(LayoutId::Velocity),
            Some((shader_gen::RECV_MOTIONS_BINDING, &motions)),
        );
        let buffer_reads = pass.buffer_reads;
        let mut rp = pass.begin_clear(wgpu::Color::TRANSPARENT);
        rp.set_pipeline(self.r.pipeline(ShaderId::VelocityCamera));
        rp.set_bind_group(0, &camera_bg, &[]);
        rp.draw(0..3, 0..1);
        self.draw_listed(
            &mut rp,
            buffer_reads,
            &moved.listed,
            &draw_bgs,
            ShaderId::Velocity,
        );
    }

    /// The gather of the scene along the velocity target (read order `[scene, velocity,
    /// scene_depth]`, the shader's binding order).
    pub(super) fn record_motion_blur(&self, pass: &mut RecordedPass<'_>) {
        let motion = self
            .motion
            .as_ref()
            .expect("the motion_blur pass is only scheduled with motion");
        self.fullscreen_effect(
            pass,
            ShaderId::MotionBlur,
            &[],
            bytemuck::bytes_of(&motion.blur),
        );
    }
}
