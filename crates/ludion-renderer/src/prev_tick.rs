//! The previous tick as [`blend`](crate::blend) reads it: in the newer scene's space.
//!
//! Two ticks' scenes may have different [`RenderScene::origin`]s. The fields of [`PrevTick`] are
//! private and every position it hands out has had `shift` subtracted, so no reader can mix the two
//! spaces.

use ludion_core::ids::EntityId;
use ludion_core::math::glam::{Mat4, Vec3};

use crate::blend::{
    BlendData, CameraBlend, InstanceKey, ProjectileItem, UiAnchorBlend, keys, pose_of,
};
use crate::scene::{ParticleInstance, RenderScene, TrailPoint};
use crate::viewmodel::ViewmodelData;

#[derive(Clone, Copy)]
pub(crate) struct PrevTick<'a> {
    scene: &'a RenderScene,
    /// The per-list keys of `scene`.
    keys: &'a BlendData,
    /// The outer data: the pose table.
    poses: &'a BlendData,
    /// The newer origin minus this tick's: subtracted from every position.
    shift: Vec3,
}

impl<'a> PrevTick<'a> {
    pub(crate) fn new(scene: &'a RenderScene, data: &'a BlendData, next_origin: Vec3) -> Self {
        Self {
            scene,
            keys: data,
            poses: data,
            shift: next_origin - scene.origin,
        }
    }

    /// The layered source's tick: its keys, under the outer poses and shift.
    pub(crate) fn layered(self) -> Option<Self> {
        Some(Self {
            scene: &self.scene.layered.as_deref()?.scene,
            keys: self.keys.layered.as_deref()?,
            ..self
        })
    }

    pub(crate) fn pose(self, id: EntityId) -> Option<Mat4> {
        pose_of(&self.poses.poses, id).map(|model| self.moved(model))
    }

    pub(crate) fn camera(self) -> Option<CameraBlend> {
        self.keys.camera.map(|camera| self.moved_camera(camera))
    }

    pub(crate) fn view_camera(self, key: EntityId) -> Option<CameraBlend> {
        let camera = self.keys.views.iter().flatten().find(|c| c.key == key)?;
        Some(self.moved_camera(*camera))
    }

    pub(crate) fn mesh_model(self, i: usize) -> Mat4 {
        self.moved(self.scene.meshes[i].model)
    }

    pub(crate) fn sprite_center(self, i: usize) -> Vec3 {
        self.scene.sprites[i].center - self.shift
    }

    pub(crate) fn particle(self, i: usize) -> ParticleInstance {
        let mut particle = self.scene.particles[i];
        particle.center -= self.shift;
        particle
    }

    /// The newest sample of the strip keyed `key` and that strip's time; `None` without one.
    pub(crate) fn trail(self, key: EntityId) -> Option<(TrailPoint, f64)> {
        let (_, strip) = keys(&self.keys.trails, self.scene.trails.len())
            .zip(&self.scene.trails)
            .find(|(k, _)| *k == Some(key))?;
        let head = strip.points.first()?;
        let moved = |p: [f32; 3]| (Vec3::from(p) - self.shift).to_array();
        let head = TrailPoint {
            tip: moved(head.tip),
            base: moved(head.base),
            age: head.age,
        };
        Some((head, strip.time))
    }

    /// The placed world anchor of the entity `id`.
    pub(crate) fn anchor(self, id: EntityId) -> Option<UiAnchorBlend> {
        let anchors = &self.keys.ui_anchors;
        let i = anchors.binary_search_by_key(&id, |a| a.anchor).ok()?;
        let mut anchor = anchors[i];
        anchor.point = (Vec3::from(anchor.point) - self.shift).to_array();
        Some(anchor)
    }

    pub(crate) fn mesh_len(self) -> usize {
        self.scene.meshes.len()
    }

    pub(crate) fn sprite_len(self) -> usize {
        self.scene.sprites.len()
    }

    pub(crate) fn particle_len(self) -> usize {
        self.scene.particles.len()
    }

    pub(crate) fn particle_keys(self) -> &'a [InstanceKey] {
        &self.keys.particles
    }

    pub(crate) fn bullet_keys(self) -> &'a [(InstanceKey, u32)] {
        &self.keys.bullets
    }

    pub(crate) fn projectile_keys(self) -> &'a [(u64, ProjectileItem)] {
        &self.keys.projectiles
    }

    /// The viewmodel, whose poses are camera-local and so belong to no origin.
    pub(crate) fn viewmodel(self) -> Option<&'a ViewmodelData> {
        self.scene.viewmodel.as_ref()
    }

    /// `model` (something to world) in the newer space. Subtraction only: a zero shift keeps every
    /// bit, `-0.0` included.
    fn moved(self, mut model: Mat4) -> Mat4 {
        model.w_axis = (model.w_axis.truncate() - self.shift).extend(model.w_axis.w);
        model
    }

    fn moved_camera(self, mut camera: CameraBlend) -> CameraBlend {
        camera.model = self.moved(camera.model);
        camera
    }
}

#[cfg(test)]
mod tests {
    use ludion_core::math::glam::Vec4;

    use super::*;
    use crate::scene::{MeshInstance, MeshShape, SpriteInstance, TrailStrip};

    const E: EntityId = EntityId::new(1, 0);

    /// One of everything that holds a position, each at `at`.
    fn tick(at: Vec3) -> (RenderScene, BlendData) {
        let model = Mat4::from_cols(Vec4::X, Vec4::Y, Vec4::Z, at.extend(1.0));
        let mut scene = RenderScene::empty((64, 64));
        scene.meshes.push(MeshInstance {
            porosity: crate::DEFAULT_POROSITY,
            coat: [0.0; 2],
            medium: 1.0,
            shape: MeshShape::Cube,
            model,
            normal_matrix: ludion_core::math::glam::Mat3::IDENTITY,
            color: [1.0; 4],
            material: [0.5, 0.0, 0.0],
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
        });
        scene.sprites.push(SpriteInstance {
            center: at,
            right: Vec3::X,
            up: Vec3::Y,
            color: [1.0; 4],
            texture: None,
            uv: SpriteInstance::FULL_UV,
            lit: false,
            cloud_per_pixel: false,
            layer: 0,
            additive: false,
            flash: 0.0,
            flash_color: [1.0; 3],
            uv_repeat: [1.0, 1.0],
            uv_offset: [0.0, 0.0],
            medium: 1.0,
        });
        scene.particles.push(ParticleInstance {
            center: at,
            right: Vec3::X,
            up: Vec3::Y,
            size: 1.0,
            color: [1.0; 4],
            softness: 0.0,
            additive: false,
            lit: false,
            shadowed: false,
            streak: Vec3::ZERO,
            viewmodel: false,
            medium: 1.0,
            texture: None,
            uv: ParticleInstance::FULL_UV,
            soft: 0.0,
            light_wrap: 0.0,
        });
        scene.trails.push(TrailStrip {
            points: vec![TrailPoint {
                tip: at.to_array(),
                base: at.to_array(),
                age: 0.25,
            }],
            time: 3.0,
            life: 1.0,
            color: [1.0; 4],
            additive: false,
            medium: 1.0,
            end_color: None,
            ribbon: None,
        });
        let camera = CameraBlend {
            key: E,
            model,
            fov_y_deg: Some(60.0),
            ortho_height: None,
            near: 0.1,
            far: 100.0,
            aspect: 1.0,
        };
        let data = BlendData {
            poses: vec![(E, model)],
            camera: Some(camera),
            views: vec![Some(camera)],
            trails: vec![Some(E)],
            ui_anchors: vec![UiAnchorBlend {
                anchor: E,
                target: E,
                point: at.to_array(),
                view: None,
                box_px: [0.0, 0.0, 10.0, 10.0],
                inset_px: 0.0,
                follows: [true; 2],
            }],
            ..BlendData::default()
        };
        (scene, data)
    }

    /// Every converted position of `prev`.
    fn positions(prev: PrevTick<'_>) -> Vec<Vec3> {
        let w = |m: Mat4| m.w_axis.truncate();
        let (head, time) = prev.trail(E).unwrap();
        assert_eq!(time, 3.0);
        vec![
            w(prev.pose(E).unwrap()),
            w(prev.camera().unwrap().model),
            w(prev.view_camera(E).unwrap().model),
            w(prev.mesh_model(0)),
            prev.sprite_center(0),
            prev.particle(0).center,
            head.tip.into(),
            head.base.into(),
            prev.anchor(E).unwrap().point.into(),
        ]
    }

    #[test]
    fn every_position_loses_the_shift() {
        let at = Vec3::new(3.0, -2.0, 0.5);
        let (mut scene, data) = tick(at);
        scene.origin = Vec3::new(1024.0, 0.0, -2048.0);
        let next = Vec3::new(2048.0, 1024.0, -2048.0);
        let prev = PrevTick::new(&scene, &data, next);
        for (i, got) in positions(prev).into_iter().enumerate() {
            assert_eq!(got, at - Vec3::new(1024.0, 1024.0, 0.0), "accessor {i}");
        }
    }

    #[test]
    fn a_zero_shift_keeps_every_bit() {
        let at = Vec3::new(-0.0, 0.1, -0.0);
        let (scene, data) = tick(at);
        for (i, got) in positions(PrevTick::new(&scene, &data, Vec3::ZERO))
            .into_iter()
            .enumerate()
        {
            assert_eq!(
                got.to_array().map(f32::to_bits),
                at.to_array().map(f32::to_bits),
                "accessor {i}"
            );
        }
    }
}
