//! The motion-blur recorders: the velocity target (the camera's motion rebuilt from `scene_depth`,
//! then the moving meshes redrawn over it), its longest motion per tile (rows, then down them) and
//! around each tile, and the gather along them.

use ludion_core::math::glam::{Mat4, Vec3};

use super::{FrameRecorder, LayoutId, RecordedPass, ShaderId, init_buffer, storage_bytes};
use crate::graph::{FrameSize, motion_tiles};
use crate::motion::CameraMotion;
use crate::scene::RenderScene;
use crate::shader_gen;

/// The frame's motion, resolved to what the five passes upload.
pub(super) struct MotionFrame {
    /// `None` on a cut: the velocity target stays cleared, so nothing blurs.
    moved: Option<Moved>,
    rows: shader_gen::MotionMaxParams,
    tiles: shader_gen::MotionMaxParams,
    neighbours: shader_gen::MotionMaxParams,
    blur: shader_gen::MotionBlurParams,
}

/// How many tiles around its own a pixel's blur can come from: half the longest streak. The clamp
/// keeps a bad `max_streak` from making the neighbourhood loop huge.
fn motion_ring(max_streak: f32, height: u32, tile: u32) -> i32 {
    let half = 0.5 * max_streak.clamp(0.0, 0.25) * height as f32;
    ((half / tile as f32).ceil() as i32).max(1)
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
        let viewmodel_slice = scene.viewmodel.as_ref().map_or(0.0, |v| v.depth_slice);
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
                    viewmodel_slice,
                    pad0: 0.0,
                    pad1: 0.0,
                    pad2: 0.0,
                },
                listed,
                motions,
            }
        });
        // Depth to view distance: the inverse projection as `scene_depth` was written with it.
        let unproject = (view_proj * scene.camera.view.inverse()).inverse();
        let (width, height) = size.render;
        let (tile, _) = motion_tiles(size.render);
        let ring = motion_ring(motion.max_streak, height, tile);
        let longest =
            |stride: [i32; 2], start: [i32; 2], count: [i32; 2]| shader_gen::MotionMaxParams {
                aspect: width as f32 / height as f32,
                pad0: 0.0,
                stride,
                start,
                count,
            };
        let edge = tile as i32;
        let rows = longest([edge, 1], [0, 0], [edge, 1]);
        let tiles = longest([1, edge], [0, 0], [1, edge]);
        let neighbours = longest([1, 1], [-ring; 2], [2 * ring + 1; 2]);
        let blur = shader_gen::MotionBlurParams {
            aspect: width as f32 / height as f32,
            shutter: motion.shutter,
            max_streak: motion.max_streak,
            samples: motion.samples.clamp(2, 64),
            texel: 1.0 / height as f32,
            viewmodel_slice,
            tile: tile as f32,
            pad0: 0.0,
            view_z: [
                unproject.z_axis.z,
                unproject.w_axis.z,
                unproject.z_axis.w,
                unproject.w_axis.w,
            ],
        };
        Self {
            moved,
            rows,
            tiles,
            neighbours,
            blur,
        }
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

    fn motion_frame(&self) -> &MotionFrame {
        self.motion
            .as_ref()
            .expect("the motion passes are only scheduled with motion")
    }

    /// The longest motion along each row of each tile (its one read the velocity target).
    pub(super) fn record_velocity_rows(&self, pass: &mut RecordedPass<'_>) {
        let params = bytemuck::bytes_of(&self.motion_frame().rows);
        self.fullscreen_effect(pass, ShaderId::MotionMax, &[], params);
    }

    /// Each tile's longest motion (its one read the rows).
    pub(super) fn record_velocity_tiles(&self, pass: &mut RecordedPass<'_>) {
        let params = bytemuck::bytes_of(&self.motion_frame().tiles);
        self.fullscreen_effect(pass, ShaderId::MotionMax, &[], params);
    }

    /// The longest motion among the tiles around each tile (its one read the tiles).
    pub(super) fn record_velocity_neighbours(&self, pass: &mut RecordedPass<'_>) {
        let params = bytemuck::bytes_of(&self.motion_frame().neighbours);
        self.fullscreen_effect(pass, ShaderId::MotionMax, &[], params);
    }

    /// The gather of the scene along the velocity target (read order `[scene, velocity,
    /// scene_depth, velocity_neighbours]`, the shader's binding order).
    pub(super) fn record_motion_blur(&self, pass: &mut RecordedPass<'_>) {
        let params = bytemuck::bytes_of(&self.motion_frame().blur);
        self.fullscreen_effect(pass, ShaderId::MotionBlur, &[], params);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_motion_neighbourhood_reaches_half_the_longest_streak() {
        for height in [1, 128, 720, 1080, 2160] {
            let (tile, grid) = motion_tiles((height, height));
            assert!((1..=40).contains(&grid.1) && grid.1 * tile >= height);
            for step in 1..=25 {
                let streak = step as f32 / 100.0;
                let reach = motion_ring(streak, height, tile) as u32 * tile;
                assert!(
                    reach as f32 >= 0.5 * streak * height as f32,
                    "{height} {streak}"
                );
            }
        }
        assert_eq!(motion_tiles((1920, 1080)), (27, (72, 40)));
        assert_eq!(motion_ring(0.05, 1080, 27), 1);
        assert_eq!(motion_ring(0.25, 1080, 27), 5);
        assert_eq!(motion_ring(40.0, 1080, 27), 5);
    }
}
