//! First-person viewmodel extraction: which meshes are flagged, whether the frame has a camera to
//! compose them onto, and the packet data the renderer carries.
//!
//! A flagged mesh keeps its pose relative to the first-person camera entity; the renderer composes
//! that local pose onto the frame's drawn camera (`ludion_renderer::compose_viewmodel`), so the gun
//! follows the late-latched, offset camera exactly.

use std::any::TypeId;
use std::collections::BTreeSet;

use ludion_camera::{CameraRig, RigMode};
use ludion_core::codes::code;
use ludion_core::diagnostics::Diagnostic;
use ludion_core::ids::EntityId;
use ludion_core::math::glam::{DMat4, Mat3, Mat4, Vec3};
use ludion_core::math::{Affine3, quat_to_euler_xyz_degrees};
use ludion_ecs::{SemanticValidate, World};
use ludion_renderer::{MeshInstance, SharedPrefix, ViewmodelData, ViewmodelLocal, aspect_ratio};

use crate::components::{Camera, Projection, Transform, Viewmodel, ViewmodelLens};
use crate::entity_list::EntityList;

/// The entities that are viewmodels this frame: flagged, or under a flagged `Parent` ancestor.
/// Empty, with no walk, when the world has no `Viewmodel`.
pub(crate) struct FrameViewmodel {
    flagged: BTreeSet<EntityId>,
}

impl FrameViewmodel {
    pub(crate) fn of(world: &World, ids: &EntityList) -> Self {
        let mut flagged = BTreeSet::new();
        if world.component_count::<Viewmodel>() != 0 {
            let mut memo = crate::hierarchy::InheritMemo::new();
            // Only an entity with its own `Viewmodel` or a `Parent` can be flagged.
            for (_, id) in ids.with_any(
                world,
                &[
                    TypeId::of::<Viewmodel>(),
                    TypeId::of::<ludion_ecs::Parent>(),
                ],
            ) {
                let own = |e: EntityId| world.has::<Viewmodel>(e);
                if memo.resolve(world, id, own, |parent, own| parent || own, false) {
                    flagged.insert(id);
                }
            }
        }
        Self { flagged }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.flagged.is_empty()
    }

    /// The viewmodel entities, ascending.
    pub(crate) fn iter(&self) -> impl Iterator<Item = EntityId> + '_ {
        self.flagged.iter().copied()
    }

    pub(crate) fn contains(&self, id: EntityId) -> bool {
        self.flagged.contains(&id)
    }
}

/// What the frame's camera means for flagged meshes.
pub(crate) enum Site {
    /// A single perspective first-person rig camera, and no `render.view` override.
    Camera(EntityId),
    /// A `render.view` override is in force: flagged meshes draw as world meshes, unreported.
    Overridden,
    /// No such camera: flagged meshes draw as world meshes and the miss is `L1336`.
    Missing,
}

pub(crate) fn site(world: &World, ids: &EntityList, view_override: bool) -> Site {
    if view_override {
        return Site::Overridden;
    }
    let Ok(Some(cam)) = crate::extract::single_camera(world, ids) else {
        return Site::Missing;
    };
    let first_person = world
        .get::<CameraRig>(cam)
        .ok()
        .flatten()
        .is_some_and(|rig| matches!(rig.rig.mode, RigMode::FirstPerson(_)));
    let perspective = world
        .get::<Camera>(cam)
        .ok()
        .flatten()
        .is_some_and(|camera| matches!(camera.projection, Projection::Perspective { .. }));
    if first_person && perspective {
        Site::Camera(cam)
    } else {
        Site::Missing
    }
}

/// The camera's lens, and whether it was authored out of range (the defaults are used then).
pub(crate) fn lens(world: &World, cam: EntityId) -> (ViewmodelLens, bool) {
    let Some(lens) = world.get::<ViewmodelLens>(cam).ok().flatten().copied() else {
        return (ViewmodelLens::default(), true);
    };
    let value = serde_json::to_value(lens).unwrap_or_default();
    if ViewmodelLens::validate_semantics(&value).is_empty() {
        (lens, true)
    } else {
        (ViewmodelLens::default(), false)
    }
}

/// Latches the misuses: flagged meshes with no first-person camera (`L1336`, keyed by the lowest
/// flagged entity), a lens off a camera (`L1337`, per entity) and an out-of-range lens the defaults
/// replaced (`L1338`, keyed by the camera).
pub(crate) fn report(
    world: &World,
    ids: &EntityList,
    flagged: &FrameViewmodel,
    view_override: bool,
    degraded: &mut Vec<(String, Diagnostic)>,
) {
    if world.component_count::<ViewmodelLens>() != 0 {
        for (_, id) in ids.with::<ViewmodelLens>(world) {
            if !world.has::<Camera>(id) {
                let key = crate::diagnostics::offender_key(world, id);
                degraded.push((
                    format!("{key}/viewmodel-lens-not-camera"),
                    Diagnostic::new(
                        code::VIEWMODEL_LENS_NOT_ON_CAMERA,
                        format!(
                            "{id} carries a `ViewmodelLens` but has no `Camera`; it is ignored"
                        ),
                    )
                    .with_help("move the `ViewmodelLens` onto the first-person camera entity"),
                ));
            }
        }
    }
    let Some(&lowest) = flagged.flagged.first() else {
        return;
    };
    match site(world, ids, view_override) {
        Site::Overridden => {}
        Site::Missing => {
            let key = crate::diagnostics::offender_key(world, lowest);
            degraded.push((
                format!("{key}/viewmodel-no-camera"),
                Diagnostic::new(
                    code::VIEWMODEL_NO_CAMERA,
                    format!(
                        "{lowest} is a `Viewmodel` but the scene has no single perspective \
                         first-person camera; it draws as a world mesh"
                    ),
                )
                .with_help("give the scene's one camera a first-person `CameraRig`"),
            ));
        }
        Site::Camera(cam) => {
            if !lens(world, cam).1 {
                let key = crate::diagnostics::offender_key(world, cam);
                degraded.push((
                    format!("{key}/viewmodel-lens-invalid"),
                    Diagnostic::new(
                        code::VIEWMODEL_LENS_INVALID,
                        format!(
                            "{cam} carries an out-of-range `ViewmodelLens`; the defaults are used"
                        ),
                    )
                    .with_help("`ludion explain L1338`"),
                ));
            }
        }
    }
}

/// Marks each flagged mesh (`viewmodel`, no shadow) and returns the packet data with its
/// camera-local pose; `None` when the frame draws no composed mesh and no flagged particle
/// (`has_particles`). `owners` is parallel to `meshes`. Only the owned tail is walked: the shared
/// static prefix is never flagged.
#[allow(clippy::too_many_arguments)]
pub(crate) fn apply(
    world: &World,
    cam: EntityId,
    flagged: &FrameViewmodel,
    meshes: &mut SharedPrefix<MeshInstance>,
    owners: &SharedPrefix<EntityId>,
    viewport: (u32, u32),
    has_particles: bool,
    origin: Vec3,
) -> Option<ViewmodelData> {
    let camera = world.get::<Camera>(cam).ok().flatten().cloned()?;
    let (lens, _) = lens(world, cam);
    let cam_model = camera_frame(world, cam, origin);
    let cam_inverse = camera_inverse(cam_model);
    let cam_rotation_t = Mat3::from_mat4(cam_model).transpose();
    let mut locals = Vec::new();
    debug_assert!(
        owners
            .as_slices()
            .0
            .iter()
            .all(|&owner| !flagged.contains(owner)),
        "a flagged entity is in the shared static prefix"
    );
    let (start, tail) = meshes.tail_mut();
    for (k, mesh) in tail.iter_mut().enumerate() {
        let (index, owner) = (start + k, owners[start + k]);
        if !flagged.contains(owner) {
            continue;
        }
        mesh.viewmodel = true;
        mesh.cast_shadows = false;
        mesh.rain_occluder = false;
        locals.push(ViewmodelLocal {
            mesh: u32::try_from(index).ok()?,
            owner,
            model: (cam_inverse * mesh.model.as_dmat4()).as_mat4(),
            normal_matrix: cam_rotation_t * mesh.normal_matrix,
        });
    }
    if locals.is_empty() && !has_particles {
        return None;
    }
    let (_, far) = camera.depth_range();
    Some(ViewmodelData {
        fov_y_deg: lens.fov_y_deg,
        near: lens.near,
        depth_slice: lens.depth_slice,
        projection: Mat4::perspective_rh(
            lens.fov_y_deg.to_radians(),
            aspect_ratio(viewport),
            lens.near,
            far,
        ),
        locals,
        particles: Vec::new(),
    })
}

/// The frame a viewmodel item's local pose is measured in: the camera entity's rotation and
/// translation with its scale dropped, matching the rotation-translation `compose_viewmodel`
/// places locals onto. A scaled camera's scale stays in its children's locals.
pub(crate) fn camera_frame(world: &World, cam: EntityId, origin: Vec3) -> Mat4 {
    let (_, rotation, translation) =
        crate::extract::camera_entity_model(world, cam, origin).to_scale_rotation_translation();
    Mat4::from_rotation_translation(rotation, translation)
}

/// The inverse of the camera's model, in f64, that [`camera_local`] measures poses against.
pub(crate) fn camera_inverse(cam_model: Mat4) -> DMat4 {
    #[allow(clippy::disallowed_methods)] // render-side: GPU matrix, never reaches a hash
    cam_model.as_dmat4().inverse()
}

/// `world` (an entity's world model) as a [`Transform`] in the frame of the camera `cam_inverse`
/// inverts, composed in f64 as [`apply`] does for meshes.
pub(crate) fn camera_local(cam_inverse: &DMat4, world: Mat4) -> Transform {
    let local = (*cam_inverse * world.as_dmat4()).as_mat4();
    let affine = Affine3 {
        cols: [
            local.x_axis.truncate().to_array(),
            local.y_axis.truncate().to_array(),
            local.z_axis.truncate().to_array(),
            local.w_axis.truncate().to_array(),
        ],
    };
    let trs = affine.to_trs_lossy();
    Transform {
        translation: trs.translation,
        rotation: quat_to_euler_xyz_degrees(trs.rotation),
        scale: trs.scale,
    }
}
