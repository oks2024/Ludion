//! What [`RenderScene::motion`](crate::RenderScene::motion) says about movement over one tick, for
//! motion blur.
//!
//! Everything is a **step back from the drawn pose**, never a stored previous pose. A frame drawn
//! between two ticks ([`blend`](crate::blend)) moves models and the camera but not these steps, so a
//! streak has the same length at any blend alpha.

use ludion_core::math::glam::{Mat3, Mat4, Vec2, Vec3};

use crate::scene::RenderCamera;

/// Below this a determinant counts as singular.
const DET_EPS: f32 = 1e-12;

/// The movement of one tick and how much of it to blur.
///
/// ```
/// use ludion_renderer::{MotionData, RenderScene};
///
/// let mut scene = RenderScene::empty((64, 64));
/// scene.motion = Some(MotionData {
///     shutter: 0.5,
///     max_streak: 0.05,
///     samples: 16,
///     camera: None,
///     meshes: Vec::new(),
/// });
/// ```
#[derive(Clone, Debug, PartialEq)]
pub struct MotionData {
    /// Share of one tick's motion that is blurred; above 1 when a tick is shorter than the
    /// exposure. 0 blurs nothing.
    pub shutter: f32,
    /// Longest streak, as a fraction of the render height.
    pub max_streak: f32,
    /// Taps along a streak; the renderer clamps to `2..=64`.
    pub samples: u32,
    /// `None` on a camera cut or without a previous tick: nothing moves anywhere, listed meshes
    /// included.
    pub camera: Option<CameraMotion>,
    /// The meshes that moved, strictly ascending by [`MeshMotion::mesh`]. A mesh not listed moves
    /// with the camera only; a viewmodel mesh listed here is ignored.
    pub meshes: Vec<MeshMotion>,
}

/// The camera's step back over one tick.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CameraMotion {
    /// World-space linear part, previous × current⁻¹.
    pub turn: Mat3,
    /// Previous position minus current.
    pub shift: Vec3,
    /// Previous over current projection scale in x and y (a field-of-view change).
    pub zoom: Vec2,
}

impl CameraMotion {
    /// The step from `current` back to `prev`, `None` if anything in it is not finite.
    ///
    /// Both cameras must already be in the newer scene's space: move the previous one with
    /// [`RenderCamera::moved_by`]`(new_origin - old_origin)`.
    ///
    /// ```
    /// use ludion_core::math::glam::Vec3;
    /// use ludion_renderer::{CameraMotion, RenderCamera};
    ///
    /// let current = RenderCamera::default_framing((16, 9));
    /// let prev = current.moved_by(Vec3::new(1.0, 0.0, 0.0));
    /// let step = CameraMotion::between(&prev, &current).unwrap();
    /// assert!(step.shift.abs_diff_eq(Vec3::new(-1.0, 0.0, 0.0), 1e-5));
    /// ```
    pub fn between(prev: &RenderCamera, current: &RenderCamera) -> Option<Self> {
        let was = prev.view.inverse();
        let now = current.view.inverse();
        let turn = Mat3::from_mat4(was) * Mat3::from_mat4(now).inverse();
        let shift = was.w_axis.truncate() - now.w_axis.truncate();
        let zoom = Vec2::new(
            prev.projection.x_axis.x / current.projection.x_axis.x,
            prev.projection.y_axis.y / current.projection.y_axis.y,
        );
        (turn.is_finite() && shift.is_finite() && zoom.is_finite()).then_some(Self {
            turn,
            shift,
            zoom,
        })
    }

    /// The previous tick's view-projection, rebuilt from the camera `drawn` now.
    pub fn previous_view_proj(&self, drawn: &RenderCamera) -> Mat4 {
        let model = drawn.view.inverse();
        let mut previous = Mat4::from_mat3(self.turn * Mat3::from_mat4(model));
        previous.w_axis = (model.w_axis.truncate() + self.shift).extend(1.0);
        let mut projection = drawn.projection;
        projection.x_axis.x *= self.zoom.x;
        projection.y_axis.y *= self.zoom.y;
        projection * previous.inverse()
    }
}

/// One moving mesh's step back over one tick.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MeshMotion {
    /// Index into [`RenderScene::meshes`](crate::RenderScene::meshes).
    pub mesh: u32,
    /// The entity's origin in the mesh's own model space.
    pub pivot: Vec3,
    /// World-space linear part, previous × current⁻¹.
    pub turn: Mat3,
    /// Previous position of the entity's origin minus current.
    pub shift: Vec3,
}

impl MeshMotion {
    /// The step of the mesh at index `mesh`, drawn with `model`, whose entity moved from `prev_pose`
    /// to `pose`. `None` when the poses are equal, `pose` or `model` is singular, or anything is not
    /// finite.
    ///
    /// All three matrices must already be in the newer scene's space: subtract
    /// `new_origin - old_origin` from the previous pose's translation.
    ///
    /// ```
    /// use ludion_core::math::glam::{Mat4, Vec3};
    /// use ludion_renderer::MeshMotion;
    ///
    /// let was = Mat4::IDENTITY;
    /// let now = Mat4::from_translation(Vec3::X);
    /// let step = MeshMotion::between(0, now, was, now).unwrap();
    /// assert!((step.to_previous(now) * now).abs_diff_eq(was, 1e-6));
    /// ```
    pub fn between(mesh: u32, model: Mat4, prev_pose: Mat4, pose: Mat4) -> Option<Self> {
        if prev_pose == pose || singular(pose) || singular(model) {
            return None;
        }
        let pivot = model.inverse().transform_point3(pose.w_axis.truncate());
        let turn = Mat3::from_mat4(prev_pose) * Mat3::from_mat4(pose).inverse();
        let shift = prev_pose.w_axis.truncate() - pose.w_axis.truncate();
        (pivot.is_finite() && turn.is_finite() && shift.is_finite()).then_some(Self {
            mesh,
            pivot,
            turn,
            shift,
        })
    }

    /// The world-space map taking a point of the mesh drawn with `model` to where it was.
    pub fn to_previous(&self, model: Mat4) -> Mat4 {
        let pivot = model.transform_point3(self.pivot);
        let mut map = Mat4::from_mat3(self.turn);
        map.w_axis = (pivot - self.turn * pivot + self.shift).extend(1.0);
        map
    }
}

fn singular(m: Mat4) -> bool {
    let det = m.determinant();
    !det.is_finite() || det.abs() <= DET_EPS
}

#[cfg(test)]
mod tests {
    use ludion_core::ids::EntityId;
    use ludion_core::math::glam::{Quat, Vec4};

    use super::*;
    use crate::scene::{MeshInstance, MeshShape, RenderScene};
    use crate::{BlendData, blend};

    fn pose(at: Vec3, angle: f32) -> Mat4 {
        Mat4::from_rotation_translation(Quat::from_rotation_y(angle), at)
    }

    fn camera(at: Vec3, angle: f32) -> RenderCamera {
        let model = pose(at, angle);
        RenderCamera {
            view: model.inverse(),
            projection: Mat4::perspective_rh(1.0, 1.5, 0.1, 100.0),
            position: at,
        }
    }

    fn view_proj(camera: &RenderCamera) -> Mat4 {
        camera.projection * camera.view
    }

    fn assert_close(a: Mat4, b: Mat4) {
        assert!(a.abs_diff_eq(b, 1e-4), "{a} != {b}");
    }

    /// A part hanging off its entity's origin.
    fn part() -> Mat4 {
        Mat4::from_scale_rotation_translation(
            Vec3::new(0.5, 2.0, 1.0),
            Quat::from_rotation_x(0.3),
            Vec3::new(0.0, 0.0, 1.5),
        )
    }

    #[test]
    fn the_steps_rebuild_the_previous_model_and_camera() {
        let (was, now) = (
            pose(Vec3::new(1.0, 2.0, 3.0), 0.2),
            pose(Vec3::new(2.0, 2.0, 1.0), 0.9),
        );
        let step = MeshMotion::between(0, now * part(), was, now).unwrap();
        assert_close(
            step.to_previous(now * part()) * (now * part()),
            was * part(),
        );

        let mut before = camera(Vec3::new(0.0, 1.0, 6.0), 0.1);
        before.projection = Mat4::perspective_rh(1.2, 1.5, 0.1, 100.0);
        let after = camera(Vec3::new(1.0, 1.0, 5.0), 0.4);
        let step = CameraMotion::between(&before, &after).unwrap();
        assert_close(step.previous_view_proj(&after), view_proj(&before));
    }

    #[test]
    fn a_mesh_that_moves_with_the_camera_stays_on_its_pixel() {
        let shift = Vec3::new(0.7, -0.2, 0.4);
        let now = pose(Vec3::new(0.3, 0.0, 0.0), 0.0);
        let was = pose(Vec3::new(0.3, 0.0, 0.0) + shift, 0.0);
        let after = camera(Vec3::new(0.0, 0.0, 5.0), 0.0);
        let before = camera(Vec3::new(0.0, 0.0, 5.0) + shift, 0.0);
        let mesh = MeshMotion::between(0, now, was, now).unwrap();
        let cam = CameraMotion::between(&before, &after).unwrap();

        let x = now.transform_point3(Vec3::new(0.5, 0.5, 0.5));
        let current = view_proj(&after) * x.extend(1.0);
        let previous = cam.previous_view_proj(&after) * mesh.to_previous(now) * x.extend(1.0);
        assert!(current.abs_diff_eq(previous, 1e-4), "{current} {previous}");
        // The background does move.
        let still: Vec4 = cam.previous_view_proj(&after) * x.extend(1.0);
        assert!(!current.abs_diff_eq(still, 1e-2));
    }

    #[test]
    fn equal_or_degenerate_poses_have_no_step() {
        let p = pose(Vec3::X, 0.5);
        assert!(MeshMotion::between(0, p, p, p).is_none());
        let flat = Mat4::from_scale(Vec3::new(1.0, 0.0, 1.0));
        assert!(MeshMotion::between(0, flat, Mat4::IDENTITY, p).is_none());
        assert!(MeshMotion::between(0, p, Mat4::IDENTITY, flat).is_none());
    }

    #[test]
    fn a_blended_frame_keeps_the_steps_relative_to_its_pose() {
        let key = EntityId::new(1, 0);
        let (was, now) = (
            pose(Vec3::new(0.0, 0.0, 0.0), 0.0),
            pose(Vec3::new(4.0, 0.0, 0.0), 1.2),
        );
        let scene_at = |at: Mat4| {
            let mut scene = RenderScene::empty((64, 64));
            scene.meshes = vec![instance(at * part())].into();
            scene
        };
        let data = |at: Mat4| BlendData {
            poses: vec![(key, at)],
            meshes: vec![Some(key)].into(),
            ..BlendData::default()
        };
        let mut next = scene_at(now);
        let step = MeshMotion::between(0, now * part(), was, now).unwrap();
        next.motion = Some(MotionData {
            shutter: 1.0,
            max_streak: 1.0,
            samples: 8,
            camera: None,
            meshes: vec![step],
        });
        let out = blend(&scene_at(was), &data(was), &next, &data(now), 0.25);
        assert_eq!(out.motion, next.motion);

        let drawn = out.meshes[0].model;
        let blended = pose(Vec3::new(1.0, 0.0, 0.0), 0.3);
        assert_close(drawn, blended * part());
        // The same step applied to the blended pose: turned by the tick's angle about the entity's
        // origin, then shifted by the tick's distance.
        let previous_blended = pose(Vec3::new(1.0 - 4.0, 0.0, 0.0), 0.3 - 1.2);
        assert_close(step.to_previous(drawn) * drawn, previous_blended * part());
    }

    #[test]
    fn steps_taken_across_an_origin_move_match_one_origin() {
        let (was, now) = (pose(Vec3::X, 0.1), pose(Vec3::new(2.0, 0.0, 1.0), 0.6));
        let (before, after) = (
            camera(Vec3::new(0.0, 1.0, 6.0), 0.0),
            camera(Vec3::new(1.0, 1.0, 6.0), 0.2),
        );
        // The previous tick was stored against another origin.
        let moved = Vec3::new(64.0, 0.0, -32.0);
        let old_camera = before.moved_by(-moved);
        let mut old_pose = was;
        old_pose.w_axis += moved.extend(0.0);

        let camera_back = old_camera.moved_by(moved);
        let mut pose_back = old_pose;
        pose_back.w_axis -= moved.extend(0.0);

        let one = CameraMotion::between(&before, &after).unwrap();
        let two = CameraMotion::between(&camera_back, &after).unwrap();
        assert_close(
            one.previous_view_proj(&after),
            two.previous_view_proj(&after),
        );
        let one = MeshMotion::between(0, now, was, now).unwrap();
        let two = MeshMotion::between(0, now, pose_back, now).unwrap();
        assert_close(one.to_previous(now), two.to_previous(now));
    }

    fn instance(model: Mat4) -> MeshInstance {
        MeshInstance {
            shape: MeshShape::Cube,
            model,
            normal_matrix: Mat3::IDENTITY,
            color: [1.0; 4],
            material: [1.0, 0.0, 1.0],
            use_vertex_material: false,
            fade: 1.0,
            fade_height_min: -f32::MAX,
            flash: 0.0,
            flash_color: [1.0; 3],
            wrap: 0.0,
            scatter_color: [1.0; 3],
            bone_offset: 0,
            cast_shadows: true,
            rain_occluder: true,
            viewmodel: false,
            rim: [0.0; 4],
            porosity: crate::DEFAULT_POROSITY,
            medium: 1.0,
            coat: [0.0; 2],
        }
    }
}
