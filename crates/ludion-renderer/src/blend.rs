//! Display-time pose blending: a pure, GPU-free function that moves the pose-driven items of the
//! newest extracted [`RenderScene`] back toward the previous tick's poses.
//!
//! The previous *scene* is never kept. Extract records, per tick, a [`BlendData`]: the world model of
//! every entity that drives a render item, plus a parallel key list per `RenderScene` list. [`blend`]
//! turns two ticks' `BlendData` and the newer scene into the scene to draw at `alpha` between them.
//!
//! Secondary views follow the main frame: each view camera blends like the main one (paired by its
//! entity), and a layered frame's unfiltered source, the scene a view draws from, is blended with its
//! own keys against the same pose table.

use ludion_core::ids::EntityId;
use ludion_core::math::glam::{Mat3, Mat4, Quat};

use crate::prev_tick::PrevTick;
use crate::scene::{RenderCamera, RenderScene, SpotLightData};
use crate::shared_prefix::SharedPrefix;
use crate::ui_anchor::blend_ui_anchors;
use crate::viewmodel::compose_viewmodel;

/// The poses and per-item keys one extracted tick records for [`blend`].
///
/// Each `Vec<Option<EntityId>>` is parallel to the [`RenderScene`] list of the same name: the same
/// length, or empty (every item unkeyed). `Some(key)` names the entity whose world affine moved the
/// item; `None` takes the newer tick unchanged. `poses` and `snaps` are sorted ascending.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct BlendData {
    /// Bumped when the world is replaced (restore, scene load): blending across epochs is a cut.
    pub epoch: u64,
    /// The `render_pose` model of every keyed entity, ascending by id.
    pub poses: Vec<(EntityId, Mat4)>,
    /// Keys cut this tick (the entity itself or an ancestor): they take the newer pose, ascending.
    pub snaps: Vec<EntityId>,
    /// The camera's pose and projection inputs, when the scene's camera comes from an entity.
    pub camera: Option<CameraBlend>,
    /// Keys parallel to [`RenderScene::meshes`]. The shared part, if any, is the static prefix's
    /// and is all `None`: statics are never keyed.
    pub meshes: SharedPrefix<Option<EntityId>>,
    /// Keys parallel to [`RenderScene::sprites`].
    pub sprites: Vec<Option<EntityId>>,
    /// Keys parallel to [`RenderScene::lights`].
    pub lights: Vec<Option<EntityId>>,
    /// Keys parallel to [`RenderScene::spot_lights`].
    pub spot_lights: Vec<Option<EntityId>>,
    /// Keys parallel to [`RenderScene::texts`].
    pub texts: Vec<Option<EntityId>>,
    /// Keys parallel to [`RenderScene::ground_markers`].
    pub ground_markers: Vec<Option<EntityId>>,
    /// Keys parallel to [`RenderScene::drop_shadows`].
    pub drop_shadows: Vec<Option<EntityId>>,
    /// Keys parallel to [`RenderScene::decals`].
    pub decals: Vec<Option<EntityId>>,
    /// Keys parallel to [`RenderScene::trails`]: the entity carrying each `Trail`, never a skin.
    /// A strip pairs with the previous tick's strip of the same key; a snapped or unpaired one takes
    /// the newer tick.
    pub trails: Vec<Option<EntityId>>,
    /// Instance keys for the leading [`RenderScene::particles`] (the emitters'; pool billboards
    /// follow them unkeyed), ascending; empty when uncollected. An unsorted list, or one longer
    /// than the scene's particles, is treated as unkeyed.
    pub particles: Vec<InstanceKey>,
    /// Volley bullets: each key with its index into [`RenderScene::sprites`], ascending by key.
    /// The matching `sprites` key entries stay `None`.
    pub bullets: Vec<(InstanceKey, u32)>,
    /// Projectile-pool shots: each key (`index << 32 | generation`) with the scene item that draws
    /// it, ascending by key. A shot has no owner entity, so its mesh entry in `meshes` is `None`.
    pub projectiles: Vec<(u64, ProjectileItem)>,
    /// Each secondary view's camera, parallel to [`RenderScene::views`], or empty (every view
    /// unkeyed). A view camera pairs with the previous tick's entry of the same `key`; a missing or
    /// snapped one takes the newer tick.
    pub views: Vec<Option<CameraBlend>>,
    /// Keys parallel to the lists of [`RenderScene::layered`]'s unfiltered scene. Only its item
    /// keys are read: the outer `poses`, `snaps` and `epoch` serve, and the pose table covers both.
    pub layered: Option<Box<BlendData>>,
    /// Keys parallel to [`RenderScene::ui`]: the entity whose `UiWorldAnchor` placed the row (the
    /// element itself, or the outermost group whose anchor moved its chain). Empty when no row is
    /// anchored; `ui_anchors` resolves each key.
    pub ui: Vec<Option<EntityId>>,
    /// Every placed world anchor of the tick, ascending by `anchor`.
    pub ui_anchors: Vec<UiAnchorBlend>,
}

/// One placed `UiWorldAnchor`, as the tick drew it: what [`blend`] needs to re-place its rows
/// against the blended camera and target point.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct UiAnchorBlend {
    /// The entity carrying the anchor (the key in [`BlendData::ui`]).
    pub anchor: EntityId,
    /// The anchor's target entity.
    pub target: EntityId,
    /// The target's world point plus the anchor's `world_offset`, this tick.
    pub point: [f32; 3],
    /// `None` projects through the main camera; `Some(i)` through `RenderScene::views[i]`.
    pub view: Option<u32>,
    /// The pixel box `[x, y, w, h]` the placement used.
    pub box_px: [f32; 4],
    /// The edge inset in pixels the placement used.
    pub inset_px: f32,
    /// Whether the rows follow the anchor on x and y; an axis the layout pins stays put.
    pub follows: [bool; 2],
}

/// The scene item that draws one pool projectile.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProjectileItem {
    /// An index into [`RenderScene::meshes`].
    Mesh(u32),
    /// An index into [`RenderScene::meshes`] for a shot drawn with its own orientation or scale
    /// (an oriented draw, an asset-mesh look, a fading tag). It blends the whole transform —
    /// translation and scale lerped, rotation slerped — and rebuilds the normal matrix; a
    /// [`Mesh`](Self::Mesh) shot only lerps its translation.
    Posed(u32),
    /// An index into [`RenderScene::particles`].
    Particle(u32),
}

/// The identity of one particle or bullet across ticks.
///
/// The field order is the sort order, so continuous particles (`burst == false`) sort before burst
/// ones, matching emission order. A bullet uses `burst: false` and its index in the volley; a
/// particle's `index` is its stream index, negative for an endless emitter's past.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct InstanceKey {
    /// The emitting or firing entity.
    pub owner: EntityId,
    /// When the emitter or volley started, in its own units.
    pub started: u64,
    /// Whether the particle belongs to a burst stream.
    pub burst: bool,
    /// The stream or bullet index.
    pub index: i64,
}

/// What [`blend`] needs to re-derive the camera between two ticks.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CameraBlend {
    /// The camera entity.
    pub key: EntityId,
    /// The camera's world model (camera space to world).
    pub model: Mat4,
    /// Vertical field of view in degrees; `None` for a projection that is not blended.
    pub fov_y_deg: Option<f32>,
    /// World height of an orthographic projection; `None` for a perspective one.
    pub ortho_height: Option<f32>,
    /// Near plane distance.
    pub near: f32,
    /// Far plane distance.
    pub far: f32,
    /// Viewport aspect ratio.
    pub aspect: f32,
}

/// The scene to draw at `alpha` between the previous tick (`prev`) and the newer one (`next`,
/// described by `next_data`).
///
/// Returns `next.clone()` bit-exactly when `alpha >= 1`, when the epochs differ, or when `prev`
/// holds no poses and no instance keys. Each keyed item moves by the delta that takes its entity's
/// newer pose to the pose interpolated (scale and translation lerped, rotation slerped) between the
/// two ticks; a snapped, newly spawned, unmoved or degenerate key gets no delta. A particle or
/// bullet found in both ticks by [`InstanceKey`] is lerped between its two samples; a birth or
/// death takes the newer tick. A trail strip found in both ticks by its key has its head pair
/// lerped between the two ticks' newest samples and its older samples aged back to the blended
/// instant. Everything not pose-driven comes from `next`. A keyed list whose length differs from
/// its scene list is treated as unkeyed. Each secondary view's camera blends like the main camera
/// when the previous tick holds the same key (a perspective field of view lerps, as does an
/// orthographic view height); a layered frame's source scene blends when both ticks are layered.
///
/// The two scenes may have different [`RenderScene::origin`]s: the previous tick is converted where
/// it is read, and the result has the newer one's.
///
/// ```
/// use ludion_renderer::{BlendData, RenderScene, blend};
/// let scene = RenderScene::empty((64, 64));
/// let out = blend(&scene, &BlendData::default(), &scene, &BlendData::default(), 0.5);
/// assert_eq!(out, scene);
/// ```
pub fn blend(
    prev_scene: &RenderScene,
    prev: &BlendData,
    next: &RenderScene,
    next_data: &BlendData,
    alpha: f32,
) -> RenderScene {
    let alpha = if alpha.is_nan() {
        1.0
    } else {
        alpha.clamp(0.0, 1.0)
    };
    if alpha >= 1.0
        || prev.epoch != next_data.epoch
        || (prev.poses.is_empty()
            && prev.particles.is_empty()
            && prev.bullets.is_empty()
            && prev.projectiles.is_empty()
            && prev.ui_anchors.is_empty()
            && prev.trails.is_empty()
            && prev.views.iter().all(Option::is_none))
    {
        return next.clone();
    }
    let prev = PrevTick::new(prev_scene, prev, next.origin);
    let mut out = next.clone();
    blend_items(prev, next, next_data, next_data, alpha, &mut out);

    // A layered frame's views draw from its unfiltered source: blend that with the outer poses.
    if let (Some(prev_source), Some(next_layered), Some(next_source)) = (
        prev.layered(),
        next_data.layered.as_deref(),
        next.layered.as_deref(),
    ) && let Some(mut source) = out.layered.take()
    {
        blend_items(
            prev_source,
            &next_source.scene,
            next_layered,
            next_data,
            alpha,
            &mut source.scene,
        );
        out.layered = Some(source);
    }

    for (i, view) in out.views.iter_mut().enumerate() {
        let Some(n) = next_data.views.get(i).and_then(Option::as_ref) else {
            continue;
        };
        let Some(p) = prev.view_camera(n.key) else {
            continue;
        };
        blend_camera(&p, n, &next_data.snaps, alpha, &mut view.camera);
    }

    let locals_moved = blend_viewmodel(prev, next_data, alpha, &mut out);

    // The drawn camera the viewmodel composes onto: the blended one, else the newer tick's when
    // only a local pose or flash centre moved.
    let mut camera_model = None;
    if let (Some(p), Some(n)) = (prev.camera(), &next_data.camera) {
        camera_model = blend_camera(&p, n, &next_data.snaps, alpha, &mut out.camera);
    }
    if camera_model.is_none() && locals_moved {
        camera_model = next_data.camera.map(|c| c.model);
    }
    if let Some(model) = camera_model {
        compose_viewmodel(&mut out, model);
    }
    blend_ui_anchors(prev, next, next_data, alpha, &mut out);
    out
}

/// Moves `camera` (the newer tick's) to its pose at `alpha` between `p` and `n`: the model lerped
/// (scale and translation) and slerped (rotation), a perspective field of view or an orthographic
/// view height lerped. Returns the blended model, or `None` when the camera took the newer tick
/// (another entity, snapped, another aspect, unmoved, or a degenerate blend).
fn blend_camera(
    p: &CameraBlend,
    n: &CameraBlend,
    snaps: &[EntityId],
    alpha: f32,
    camera: &mut RenderCamera,
) -> Option<Mat4> {
    if p.key != n.key
        || snaps.binary_search(&n.key).is_ok()
        // A resize moves a camera held by its limits, so the older pose fits no frame of the new shape.
        || p.aspect != n.aspect
        || (p.model == n.model && p.fov_y_deg == n.fov_y_deg && p.ortho_height == n.ortho_height)
    {
        return None;
    }
    let model = trs_lerp(p.model, n.model, alpha);
    if !model.is_finite() || model.determinant().abs() <= DET_EPS {
        return None;
    }
    camera.view = model.inverse();
    camera.position = model.w_axis.truncate();
    if let (Some(a), Some(b)) = (p.fov_y_deg, n.fov_y_deg) {
        let fov = a + (b - a) * alpha;
        camera.projection = Mat4::perspective_rh(fov.to_radians(), n.aspect, n.near, n.far);
    }
    // Equal heights keep the newer tick's matrix, bit for bit.
    if let (Some(a), Some(b)) = (p.ortho_height, n.ortho_height)
        && a != b
    {
        let half_h = (a + (b - a) * alpha) * 0.5;
        let half_w = half_h * n.aspect;
        camera.projection = Mat4::orthographic_rh(-half_w, half_w, -half_h, half_h, n.near, n.far);
    }
    Some(model)
}

/// Moves every keyed list of `out` (a clone of `next`) from the newer tick's pose toward the pose at
/// `alpha`. `prev` and `next_keys` hold the per-list keys of the two scenes; `outer` supplies the
/// newer tick's poses and snaps they resolve against (the same data for the main lists, the outer
/// data for a layered source's).
fn blend_items(
    prev: PrevTick<'_>,
    next: &RenderScene,
    next_keys: &BlendData,
    outer: &BlendData,
    alpha: f32,
    out: &mut RenderScene,
) {
    let delta = |key: Option<EntityId>| -> Option<Mat4> { delta_for(prev, outer, key?, alpha) };

    // The shared leading meshes are statics, which are unkeyed: only the owned tail moves.
    let (shared, tail) = out.meshes.tail_mut();
    let keyed = next_keys.meshes.len() == next.meshes.len();
    debug_assert!(
        !keyed
            || next_keys
                .meshes
                .iter()
                .take(shared)
                .all(|key| key.is_none()),
        "the shared mesh prefix is unkeyed"
    );
    for (i, inst) in tail.iter_mut().enumerate() {
        let key = if keyed {
            next_keys.meshes[shared + i]
        } else {
            None
        };
        if let Some(d) = delta(key) {
            inst.model = d * inst.model;
            let d3 = Mat3::from_mat4(d);
            if d3.determinant().abs() > DET_EPS {
                inst.normal_matrix = d3.inverse().transpose() * inst.normal_matrix;
            }
        }
    }
    for (inst, key) in out
        .sprites
        .iter_mut()
        .zip(keys(&next_keys.sprites, next.sprites.len()))
    {
        if let Some(d) = delta(key) {
            inst.center = d.transform_point3(inst.center);
            inst.right = d.transform_vector3(inst.right);
            inst.up = d.transform_vector3(inst.up);
        }
    }
    for (inst, key) in out
        .lights
        .iter_mut()
        .zip(keys(&next_keys.lights, next.lights.len()))
    {
        if let Some(d) = delta(key) {
            inst.position = d.transform_point3(inst.position);
        }
    }
    for (inst, key) in out
        .spot_lights
        .iter_mut()
        .zip(keys(&next_keys.spot_lights, next.spot_lights.len()))
    {
        if let Some(d) = delta(key) {
            move_spot(inst, d);
        }
    }
    for (inst, key) in out
        .texts
        .iter_mut()
        .zip(keys(&next_keys.texts, next.texts.len()))
    {
        if let Some(d) = delta(key) {
            inst.position = d.transform_point3(inst.position);
        }
    }
    for (inst, key) in out
        .ground_markers
        .iter_mut()
        .zip(keys(&next_keys.ground_markers, next.ground_markers.len()))
    {
        if let Some(d) = delta(key) {
            // The shape is already scaled to world units: only the translation follows the entity.
            let t = d.transform_point3(inst.model.w_axis.truncate());
            inst.model.w_axis = t.extend(inst.model.w_axis.w);
        }
    }
    for (inst, key) in out
        .drop_shadows
        .iter_mut()
        .zip(keys(&next_keys.drop_shadows, next.drop_shadows.len()))
    {
        if let Some(d) = delta(key) {
            inst.anchor = d.transform_point3(inst.anchor);
        }
    }
    for (inst, key) in out
        .decals
        .iter_mut()
        .zip(keys(&next_keys.decals, next.decals.len()))
    {
        if let Some(d) = delta(key) {
            inst.box_to_world = d * inst.box_to_world;
            inst.world_to_box = inst.box_to_world.inverse();
        }
    }
    for (strip, key) in out
        .trails
        .iter_mut()
        .zip(keys(&next_keys.trails, next.trails.len()))
    {
        let Some(key) = key else { continue };
        if outer.snaps.binary_search(&key).is_ok() {
            continue;
        }
        crate::trail::blend_strip(prev, key, strip, alpha);
    }

    blend_particles(prev, next, next_keys, &outer.snaps, alpha, out);
    blend_bullets(prev, next_keys, &outer.snaps, alpha, out);
    blend_projectiles(prev, next_keys, alpha, out);
}

/// Interpolates the viewmodel's camera-local poses and flash centres between the two ticks, so a
/// recoil or sway moves smoothly beside the blended camera. Meshes pair by owner (the n-th
/// occurrence with the n-th), flash particles by [`InstanceKey`]; a snapped owner takes the newer
/// local. Returns whether anything changed, which means `out` needs a fresh compose.
fn blend_viewmodel(
    prev: PrevTick<'_>,
    next_data: &BlendData,
    alpha: f32,
    out: &mut RenderScene,
) -> bool {
    let (Some(prev_vm), Some(_)) = (prev.viewmodel(), &out.viewmodel) else {
        return false;
    };
    let prev_keys = prev.particle_keys();
    let keyed_particles = prev_keys.len() <= prev.particle_len()
        && next_data.particles.len() <= out.particles.len()
        && sorted(prev_keys, |k| *k)
        && sorted(&next_data.particles, |k| *k);
    let Some(mut vm) = out.viewmodel.take() else {
        return false;
    };
    let mut changed = false;

    for i in 0..vm.locals.len() {
        let owner = vm.locals[i].owner;
        if next_data.snaps.binary_search(&owner).is_ok() {
            continue;
        }
        let nth = vm.locals[..i].iter().filter(|l| l.owner == owner).count();
        let Some(old) = prev_vm.locals.iter().filter(|l| l.owner == owner).nth(nth) else {
            continue;
        };
        let local = &mut vm.locals[i];
        if old.model == local.model {
            continue;
        }
        let model = trs_lerp(old.model, local.model, alpha);
        if !model.is_finite() {
            continue;
        }
        let (scale, rotation, _) = model.to_scale_rotation_translation();
        let inverse_scale = scale.map(|s| if s == 0.0 { 0.0 } else { 1.0 / s });
        local.model = model;
        local.normal_matrix = Mat3::from_quat(rotation) * Mat3::from_diagonal(inverse_scale);
        changed = true;
    }

    if keyed_particles {
        for local in &mut vm.particles {
            let Some(key) = next_data.particles.get(local.particle as usize) else {
                continue;
            };
            if next_data.snaps.binary_search(&key.owner).is_ok() {
                continue;
            }
            let Some(old) = prev_vm
                .particles
                .iter()
                .find(|p| prev_keys.get(p.particle as usize) == Some(key))
            else {
                continue;
            };
            if old.center != local.center {
                local.center = old.center.lerp(local.center, alpha);
                changed = true;
            }
        }
    }

    out.viewmodel = Some(vm);
    changed
}

/// Substitutes a latched camera's rotation into `scene`, keeping its drawn position.
///
/// `tick` is the tick's own camera and `latched` the same camera re-resolved with fresher look. The
/// scene's position moves by what the look changed (the eye offset turning with yaw), so a blended
/// position is kept and only the rotation is replaced; the projection is untouched. With no
/// interpolation the scene's position is `tick`'s, and the camera becomes `latched` exactly. Never
/// call it for a zero extra look: that frame draws the packet's scene as is.
pub fn latch_camera(scene: &mut RenderScene, tick: &CameraBlend, latched: &CameraBlend) {
    let mut model = latched.model;
    let position = scene.camera.position + (latched.model.w_axis - tick.model.w_axis).truncate();
    model.w_axis = position.extend(latched.model.w_axis.w);
    if model.is_finite() && model.determinant().abs() > DET_EPS {
        scene.camera.view = model.inverse();
        scene.camera.position = position;
        compose_viewmodel(scene, model);
    }
}

const DET_EPS: f32 = 1e-12;

fn sorted<T>(list: &[T], key: impl Fn(&T) -> InstanceKey) -> bool {
    list.windows(2).all(|w| key(&w[0]) < key(&w[1]))
}

/// Calls `f(prev_index, next_index)` for each key present in both sorted lists, skipping snapped
/// owners; does nothing when either list is unsorted.
fn matched<T>(
    prev: &[T],
    next: &[T],
    key: impl Fn(&T) -> InstanceKey,
    snaps: &[EntityId],
    mut f: impl FnMut(usize, usize),
) {
    if !sorted(prev, &key) || !sorted(next, &key) {
        return;
    }
    let (mut i, mut j) = (0, 0);
    while i < prev.len() && j < next.len() {
        let (a, b) = (key(&prev[i]), key(&next[j]));
        match a.cmp(&b) {
            std::cmp::Ordering::Less => i += 1,
            std::cmp::Ordering::Greater => j += 1,
            std::cmp::Ordering::Equal => {
                if snaps.binary_search(&b.owner).is_err() {
                    f(i, j);
                }
                i += 1;
                j += 1;
            }
        }
    }
}

fn blend_particles(
    prev: PrevTick<'_>,
    next: &RenderScene,
    next_data: &BlendData,
    snaps: &[EntityId],
    alpha: f32,
    out: &mut RenderScene,
) {
    let prev_keys = prev.particle_keys();
    if prev_keys.len() > prev.particle_len() || next_data.particles.len() > next.particles.len() {
        return;
    }
    matched(
        prev_keys,
        &next_data.particles,
        |k| *k,
        snaps,
        |i, j| {
            let (a, b) = (prev.particle(i), &next.particles[j]);
            let o = &mut out.particles[j];
            o.center = a.center.lerp(b.center, alpha);
            o.size = a.size + (b.size - a.size) * alpha;
            for c in 0..4 {
                o.color[c] = a.color[c] + (b.color[c] - a.color[c]) * alpha;
            }
        },
    );
}

fn blend_bullets(
    prev: PrevTick<'_>,
    next_data: &BlendData,
    snaps: &[EntityId],
    alpha: f32,
    out: &mut RenderScene,
) {
    let in_range =
        |list: &[(InstanceKey, u32)], len: usize| list.iter().all(|(_, s)| (*s as usize) < len);
    let prev_keys = prev.bullet_keys();
    if !in_range(prev_keys, prev.sprite_len()) || !in_range(&next_data.bullets, out.sprites.len()) {
        return;
    }
    matched(
        prev_keys,
        &next_data.bullets,
        |(k, _)| *k,
        snaps,
        |i, j| {
            let a = prev.sprite_center(prev_keys[i].1 as usize);
            let o = &mut out.sprites[next_data.bullets[j].1 as usize];
            o.center = a.lerp(o.center, alpha);
        },
    );
}

/// Lerps each pool shot found in both ticks (by its `index << 32 | generation` key) between its two
/// positions; a birth or death takes the newer tick. A shot has no owner, so nothing snaps it.
fn blend_projectiles(prev: PrevTick<'_>, next_data: &BlendData, alpha: f32, out: &mut RenderScene) {
    let in_range = |list: &[(u64, ProjectileItem)], meshes: usize, particles: usize| {
        list.iter().all(|(_, item)| match *item {
            ProjectileItem::Mesh(i) | ProjectileItem::Posed(i) => (i as usize) < meshes,
            ProjectileItem::Particle(i) => (i as usize) < particles,
        })
    };
    let prev_keys = prev.projectile_keys();
    if !in_range(prev_keys, prev.mesh_len(), prev.particle_len())
        || !in_range(
            &next_data.projectiles,
            out.meshes.len(),
            out.particles.len(),
        )
        || !prev_keys.windows(2).all(|w| w[0].0 < w[1].0)
        || !next_data.projectiles.windows(2).all(|w| w[0].0 < w[1].0)
    {
        return;
    }
    let (mut i, mut j) = (0, 0);
    while i < prev_keys.len() && j < next_data.projectiles.len() {
        let ((ka, a), (kb, b)) = (prev_keys[i], next_data.projectiles[j]);
        match ka.cmp(&kb) {
            std::cmp::Ordering::Less => i += 1,
            std::cmp::Ordering::Greater => j += 1,
            std::cmp::Ordering::Equal => {
                match (a, b) {
                    (
                        ProjectileItem::Mesh(a) | ProjectileItem::Posed(a),
                        ProjectileItem::Mesh(b),
                    ) => {
                        let from = prev.mesh_model(a as usize).w_axis;
                        let o = &mut out.meshes[b as usize].model.w_axis;
                        *o = from.lerp(*o, alpha);
                    }
                    (
                        ProjectileItem::Mesh(a) | ProjectileItem::Posed(a),
                        ProjectileItem::Posed(b),
                    ) => {
                        let next = &mut out.meshes[b as usize];
                        let model = trs_lerp(prev.mesh_model(a as usize), next.model, alpha);
                        let (scale, rotation, _) = model.to_scale_rotation_translation();
                        if model.is_finite() && scale.abs().min_element() >= 1e-12 {
                            next.model = model;
                            next.normal_matrix =
                                Mat3::from_quat(rotation) * Mat3::from_diagonal(scale.recip());
                        }
                    }
                    (ProjectileItem::Particle(a), ProjectileItem::Particle(b)) => {
                        let from = prev.particle(a as usize).center;
                        let o = &mut out.particles[b as usize].center;
                        *o = from.lerp(*o, alpha);
                    }
                    _ => {}
                }
                i += 1;
                j += 1;
            }
        }
    }
}

/// The keys for a list of `len` items: the parallel list when it matches, otherwise all unkeyed.
pub(crate) fn keys(
    list: &[Option<EntityId>],
    len: usize,
) -> impl Iterator<Item = Option<EntityId>> + '_ {
    let keyed = list.len() == len;
    (0..len).map(move |i| if keyed { list[i] } else { None })
}

pub(crate) fn pose_of(poses: &[(EntityId, Mat4)], key: EntityId) -> Option<Mat4> {
    poses
        .binary_search_by_key(&key, |(id, _)| *id)
        .ok()
        .map(|i| poses[i].1)
}

/// The world-space delta taking `key`'s newer pose to its pose at `alpha`; `None` when the item
/// should stay exactly where the newer tick put it.
fn delta_for(prev: PrevTick<'_>, next: &BlendData, key: EntityId, alpha: f32) -> Option<Mat4> {
    if next.snaps.binary_search(&key).is_ok() {
        return None;
    }
    let w_prev = prev.pose(key)?;
    let w_next = pose_of(&next.poses, key)?;
    if w_prev == w_next {
        return None;
    }
    let det = w_next.determinant();
    if !det.is_finite() || det.abs() < DET_EPS {
        return None;
    }
    let d = trs_lerp(w_prev, w_next, alpha) * w_next.inverse();
    d.is_finite().then_some(d)
}

/// Scale and translation lerped, rotation slerped (shortest arc), recomposed.
fn trs_lerp(a: Mat4, b: Mat4, t: f32) -> Mat4 {
    let (sa, ra, ta) = a.to_scale_rotation_translation();
    let (sb, rb, tb) = b.to_scale_rotation_translation();
    let r: Quat = ra.slerp(rb, t);
    Mat4::from_scale_rotation_translation(sa.lerp(sb, t), r, ta.lerp(tb, t))
}

fn move_spot(inst: &mut SpotLightData, d: Mat4) {
    inst.position = d.transform_point3(inst.position);
    let dir = d.transform_vector3(inst.direction);
    inst.direction = if dir.length_squared() > 0.0 {
        dir.normalize()
    } else {
        inst.direction
    };
}

#[cfg(test)]
mod tests {
    use super::*;
    use ludion_core::math::glam::Vec3;

    use crate::scene::{
        DecalBlend, DecalInstance, DecalMaps, DecalReceivers, DropShadowInstance,
        GroundMarkerInstance, GroundMarkerShape, MeshInstance, MeshShape, PointLightData,
        SpriteInstance, TextRun,
    };

    const E1: EntityId = EntityId::new(1, 0);
    const E2: EntityId = EntityId::new(2, 0);

    fn at(x: f32) -> Mat4 {
        Mat4::from_translation(Vec3::new(x, 0.0, 0.0))
    }

    fn mesh(model: Mat4) -> MeshInstance {
        MeshInstance {
            porosity: crate::DEFAULT_POROSITY,
            coat: [0.0; 2],
            medium: 1.0,
            shape: MeshShape::Cube,
            model,
            normal_matrix: Mat3::from_mat4(model),
            color: [1.0, 0.0, 0.0, 1.0],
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
        }
    }

    fn sprite(center: Vec3) -> SpriteInstance {
        SpriteInstance {
            center,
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
        }
    }

    fn point(position: Vec3) -> PointLightData {
        PointLightData {
            position,
            color: Vec3::ONE,
            intensity: 1.0,
            range: 5.0,
            dynamic: false,
            shadow: None,
            scatter: 0.0,
        }
    }

    fn spot(position: Vec3) -> SpotLightData {
        SpotLightData {
            position,
            direction: Vec3::X,
            color: Vec3::ONE,
            intensity: 1.0,
            range: 5.0,
            cos_inner: 0.9,
            cos_outer: 0.8,
            dynamic: false,
            shadow: None,
            scatter: 0.0,
        }
    }

    fn text(position: Vec3) -> TextRun {
        TextRun {
            position,
            size: 1.0,
            color: [1.0; 4],
            text: String::new(),
            quads: Vec::new(),
            extent: [0.0, 0.0],
            font: None,
        }
    }

    fn marker(model: Mat4) -> GroundMarkerInstance {
        GroundMarkerInstance {
            shape: GroundMarkerShape::Disc { radius: 2.0 },
            model,
            color: [1.0; 4],
            inner_color: [1.0; 4],
            style: crate::scene::GroundMarkerStyle::default(),
            flicker_seed: 0,
            clip: None,
            layer: None,
        }
    }

    fn shadow(anchor: Vec3) -> DropShadowInstance {
        DropShadowInstance {
            shape: GroundMarkerShape::Disc { radius: 1.0 },
            anchor,
            yaw: 0.0,
            opacity: 0.5,
            softness: 0.5,
            max_distance: 10.0,
            fade_distance: 2.0,
            exclude: Vec::new(),
        }
    }

    fn decal(box_to_world: Mat4) -> DecalInstance {
        DecalInstance {
            box_to_world,
            world_to_box: box_to_world.inverse(),
            blend: DecalBlend::Multiply,
            color: [1.0; 4],
            opacity: 1.0,
            roughness: None,
            metallic: 0.0,
            ripples: 1.0,
            uv_rect: [0.0, 0.0, 1.0, 1.0],
            angle_fade: [60.0, 80.0],
            layer: 0,
            maps: DecalMaps::default(),
            receivers: DecalReceivers::Exclude(Vec::new()),
        }
    }

    /// One item of every kind keyed to `E1`, at x = `x`.
    fn world(x: f32) -> (RenderScene, BlendData) {
        let mut s = RenderScene::empty((64, 64));
        s.meshes.push(mesh(at(x)));
        s.sprites.push(sprite(Vec3::new(x, 0.0, 0.0)));
        s.lights.push(point(Vec3::new(x, 0.0, 0.0)));
        s.spot_lights.push(spot(Vec3::new(x, 0.0, 0.0)));
        s.texts.push(text(Vec3::new(x, 0.0, 0.0)));
        s.ground_markers.push(marker(at(x)));
        s.drop_shadows.push(shadow(Vec3::new(x, 0.0, 0.0)));
        s.decals.push(decal(at(x)));
        let k = vec![Some(E1)];
        let d = BlendData {
            epoch: 1,
            poses: vec![(E1, at(x))],
            meshes: k.clone().into(),
            sprites: k.clone(),
            lights: k.clone(),
            spot_lights: k.clone(),
            texts: k.clone(),
            ground_markers: k.clone(),
            drop_shadows: k.clone(),
            decals: k,
            ..BlendData::default()
        };
        (s, d)
    }

    fn assert_x(s: &RenderScene, x: f32) {
        assert_eq!(s.meshes[0].model.w_axis.x, x);
        assert_eq!(s.sprites[0].center.x, x);
        assert_eq!(s.lights[0].position.x, x);
        assert_eq!(s.spot_lights[0].position.x, x);
        assert_eq!(s.texts[0].position.x, x);
        assert_eq!(s.ground_markers[0].model.w_axis.x, x);
        assert_eq!(s.drop_shadows[0].anchor.x, x);
        assert_eq!(s.decals[0].box_to_world.w_axis.x, x);
    }

    #[test]
    fn midpoint_lands_halfway() {
        let (_, p) = world(0.0);
        let (s, n) = world(1.0);
        assert_x(&blend(&s, &p, &s, &n, 0.5), 0.5);
    }

    #[test]
    fn alpha_one_is_next_and_zero_is_previous() {
        let (_, p) = world(0.0);
        let (s, n) = world(1.0);
        assert_eq!(blend(&s, &p, &s, &n, 1.0), s);
        assert_eq!(blend(&s, &p, &s, &n, 3.0), s);
        assert_x(&blend(&s, &p, &s, &n, 0.0), 0.0);
        assert_x(&blend(&s, &p, &s, &n, -1.0), 0.0);
    }

    #[test]
    fn snap_spawn_and_epoch_take_next() {
        let (_, p) = world(0.0);
        let (s, mut n) = world(1.0);
        n.snaps = vec![E1];
        assert_eq!(blend(&s, &p, &s, &n, 0.5), s);

        let (_, mut p2) = world(0.0);
        p2.poses = vec![(E2, at(0.0))];
        let (_, n2) = world(1.0);
        assert_eq!(blend(&s, &p2, &s, &n2, 0.5), s);

        let (_, mut p3) = world(0.0);
        p3.epoch = 0;
        let (_, n3) = world(1.0);
        assert_eq!(blend(&s, &p3, &s, &n3, 0.5), s);
    }

    #[test]
    fn unkeyed_and_non_pose_fields_come_from_next() {
        let (_, p) = world(0.0);
        let (mut s, mut n) = world(1.0);
        s.meshes.push(mesh(at(7.0)));
        n.meshes.push(None);
        s.meshes[0].color = [0.0, 1.0, 0.0, 1.0];
        s.meshes[0].fade = 0.25;
        let out = blend(&s, &p, &s, &n, 0.5);
        assert_eq!(out.meshes[1], s.meshes[1]);
        assert_eq!(out.meshes[0].color, [0.0, 1.0, 0.0, 1.0]);
        assert_eq!(out.meshes[0].fade, 0.25);
        assert_eq!(out.meshes[0].model.w_axis.x, 0.5);
    }

    #[test]
    fn yaw_slerps_to_forty_five_degrees() {
        let prev = Mat4::IDENTITY;
        let next = Mat4::from_rotation_y(90f32.to_radians());
        let mut s = RenderScene::empty((64, 64));
        s.meshes.push(mesh(next));
        let p = BlendData {
            epoch: 1,
            poses: vec![(E1, prev)],
            ..BlendData::default()
        };
        let n = BlendData {
            epoch: 1,
            poses: vec![(E1, next)],
            meshes: vec![Some(E1)].into(),
            ..BlendData::default()
        };
        let out = blend(&s, &p, &s, &n, 0.5);
        let want = Mat4::from_rotation_y(45f32.to_radians());
        assert!(out.meshes[0].model.abs_diff_eq(want, 1e-5));
        assert!(
            out.meshes[0]
                .normal_matrix
                .abs_diff_eq(Mat3::from_mat4(want), 1e-5)
        );
    }

    #[test]
    fn ground_marker_moves_by_translation_only() {
        let prev = Mat4::from_scale(Vec3::splat(1.0));
        let next = Mat4::from_scale_rotation_translation(Vec3::splat(3.0), Quat::IDENTITY, Vec3::X);
        let m = marker(at(1.0));
        let mut s = RenderScene::empty((64, 64));
        s.ground_markers.push(m);
        let p = BlendData {
            epoch: 1,
            poses: vec![(E1, prev)],
            ..BlendData::default()
        };
        let n = BlendData {
            epoch: 1,
            poses: vec![(E1, next)],
            ground_markers: vec![Some(E1)],
            ..BlendData::default()
        };
        let out = blend(&s, &p, &s, &n, 0.5);
        assert_eq!(out.ground_markers[0].model.x_axis, m.model.x_axis);
        assert_eq!(out.ground_markers[0].model.w_axis.x, 0.5);
    }

    #[test]
    fn decal_inverse_follows_the_blended_box() {
        let (_, p) = world(0.0);
        let (s, n) = world(1.0);
        let out = blend(&s, &p, &s, &n, 0.5);
        let d = &out.decals[0];
        assert!((d.world_to_box * d.box_to_world).abs_diff_eq(Mat4::IDENTITY, 1e-6));
    }

    fn camera_data(x: f32, fov: f32, key: EntityId) -> BlendData {
        BlendData {
            epoch: 1,
            poses: vec![(E1, at(x))],
            camera: Some(CameraBlend {
                key,
                model: at(x),
                fov_y_deg: Some(fov),
                ortho_height: None,
                near: 0.1,
                far: 100.0,
                aspect: 1.0,
            }),
            ..BlendData::default()
        }
    }

    #[test]
    fn camera_midpoint_position_and_fov() {
        let s = RenderScene::empty((64, 64));
        let out = blend(
            &s,
            &camera_data(0.0, 60.0, E1),
            &s,
            &camera_data(2.0, 90.0, E1),
            0.5,
        );
        assert_eq!(out.camera.position, Vec3::new(1.0, 0.0, 0.0));
        assert!(out.camera.view.abs_diff_eq(at(1.0).inverse(), 1e-6));
        let want = Mat4::perspective_rh(75f32.to_radians(), 1.0, 0.1, 100.0);
        assert!(out.camera.projection.abs_diff_eq(want, 1e-5));
    }

    #[test]
    fn a_different_camera_key_takes_next() {
        let s = RenderScene::empty((64, 64));
        let out = blend(
            &s,
            &camera_data(0.0, 60.0, E1),
            &s,
            &camera_data(2.0, 90.0, E2),
            0.5,
        );
        assert_eq!(out.camera, s.camera);
    }

    #[test]
    fn a_mismatched_key_list_is_untouched() {
        let (_, p) = world(0.0);
        let (mut s, mut n) = world(1.0);
        s.meshes.push(mesh(at(1.0)));
        assert_eq!(n.meshes.len(), 1);
        let out = blend(&s, &p, &s, &n, 0.5);
        assert_eq!(out.meshes, s.meshes);
        n.meshes.clear();
        assert_eq!(blend(&s, &p, &s, &n, 0.5).meshes, s.meshes);
    }

    fn key(owner: EntityId, index: i64) -> InstanceKey {
        InstanceKey {
            owner,
            started: 0,
            burst: false,
            index,
        }
    }

    fn particle(x: f32, alpha: f32) -> crate::scene::ParticleInstance {
        crate::scene::ParticleInstance {
            center: Vec3::new(x, 0.0, 0.0),
            right: Vec3::X,
            up: Vec3::Y,
            size: 1.0,
            color: [1.0, 1.0, 1.0, alpha],
            softness: 0.0,
            additive: false,
            lit: false,
            shadowed: false,
            streak: Vec3::ZERO,
            viewmodel: false,
            medium: 1.0,
            texture: None,
            uv: crate::scene::ParticleInstance::FULL_UV,
            soft: 0.0,
            light_wrap: 0.0,
        }
    }

    fn particles(items: &[(InstanceKey, f32, f32)]) -> (RenderScene, BlendData) {
        let mut s = RenderScene::empty((64, 64));
        let mut d = BlendData {
            epoch: 1,
            ..BlendData::default()
        };
        for (k, x, a) in items {
            s.particles.push(particle(*x, *a));
            d.particles.push(*k);
        }
        (s, d)
    }

    #[test]
    fn particles_found_in_both_ticks_lerp_and_births_deaths_step() {
        let (ps, pd) = particles(&[(key(E1, 4), 0.0, 1.0), (key(E1, 5), 0.0, 1.0)]);
        let (ns, nd) = particles(&[(key(E1, 5), 1.0, 0.0), (key(E1, 6), 3.0, 1.0)]);
        let out = blend(&ps, &pd, &ns, &nd, 0.5);
        assert_eq!(out.particles.len(), 2);
        assert_eq!(out.particles[0].center.x, 0.5);
        assert_eq!(out.particles[0].color[3], 0.5);
        assert_eq!(out.particles[1], ns.particles[1]);
        assert_eq!(blend(&ps, &pd, &ns, &nd, 1.0), ns);
    }

    #[test]
    fn a_snapped_or_unsorted_particle_list_is_untouched() {
        let (ps, pd) = particles(&[(key(E1, 5), 0.0, 1.0)]);
        let (ns, mut nd) = particles(&[(key(E1, 5), 1.0, 1.0)]);
        nd.snaps = vec![E1];
        assert_eq!(blend(&ps, &pd, &ns, &nd, 0.5), ns);

        let (ps, pd) = particles(&[(key(E1, 6), 0.0, 1.0), (key(E1, 5), 0.0, 1.0)]);
        let (ns, nd) = particles(&[(key(E1, 5), 1.0, 1.0)]);
        assert_eq!(blend(&ps, &pd, &ns, &nd, 0.5), ns);
    }

    /// A scene with entity mesh `E1` at `mx`, an emitter particle at `px` (keyed), and pool shots
    /// appended: a mesh shot and a billboard shot at `sx` for each key in `shots`.
    fn with_shots(mx: f32, px: f32, sx: f32, shots: &[u64]) -> (RenderScene, BlendData) {
        let mut s = RenderScene::empty((64, 64));
        let mut d = BlendData {
            epoch: 1,
            poses: vec![(E1, at(mx))],
            ..BlendData::default()
        };
        s.meshes.push(mesh(at(mx)));
        d.meshes.push(Some(E1));
        s.particles.push(particle(px, 1.0));
        d.particles.push(key(E1, 0));
        for &k in shots {
            d.projectiles
                .push((k, ProjectileItem::Mesh(s.meshes.len() as u32)));
            s.meshes.push(mesh(at(sx)));
            d.meshes.push(None);
            d.projectiles
                .push((k + 1, ProjectileItem::Particle(s.particles.len() as u32)));
            s.particles.push(particle(sx, 1.0));
        }
        (s, d)
    }

    #[test]
    fn matched_projectiles_lerp_and_births_take_the_newer_tick() {
        let (ps, pd) = with_shots(0.0, 0.0, 0.0, &[10]);
        let (ns, nd) = with_shots(2.0, 2.0, 4.0, &[10, 20]);
        let out = blend(&ps, &pd, &ns, &nd, 0.5);
        // The entity mesh and the emitter particle still blend beside the appended shots.
        assert_eq!(out.meshes[0].model.w_axis.x, 1.0);
        assert_eq!(out.particles[0].center.x, 1.0);
        // The matched shot lerps (mesh and billboard); the birth is as extracted.
        assert_eq!(out.meshes[1].model.w_axis.x, 2.0);
        assert_eq!(out.particles[1].center.x, 2.0);
        assert_eq!(out.meshes[2], ns.meshes[2]);
        assert_eq!(out.particles[2], ns.particles[2]);
    }

    #[test]
    fn a_posed_shot_slerps_rotation_and_lerps_scale_while_a_mesh_shot_only_moves() {
        let posed = |yaw: f32, scale: f32| {
            let m = Mat4::from_scale_rotation_translation(
                Vec3::splat(scale),
                Quat::from_rotation_y(yaw),
                Vec3::ZERO,
            );
            let mut s = RenderScene::empty((64, 64));
            s.meshes.push(mesh(m));
            s.meshes.push(mesh(m));
            let d = BlendData {
                epoch: 1,
                meshes: vec![None, None].into(),
                projectiles: vec![(1, ProjectileItem::Posed(0)), (2, ProjectileItem::Mesh(1))],
                ..BlendData::default()
            };
            (s, d)
        };
        let (ps, pd) = posed(0.0, 1.0);
        let (ns, nd) = posed(std::f32::consts::FRAC_PI_2, 3.0);
        let out = blend(&ps, &pd, &ns, &nd, 0.5);
        let (scale, rotation, _) = out.meshes[0].model.to_scale_rotation_translation();
        assert!((scale.x - 2.0).abs() < 1e-5);
        assert!(
            rotation
                .dot(Quat::from_rotation_y(std::f32::consts::FRAC_PI_4))
                .abs()
                > 0.99999
        );
        assert_eq!(out.meshes[1].model.x_axis, ns.meshes[1].model.x_axis);
    }

    #[test]
    fn a_pool_only_scene_still_interpolates() {
        let mk = |x: f32| {
            let mut s = RenderScene::empty((64, 64));
            s.particles.push(particle(x, 1.0));
            let d = BlendData {
                epoch: 1,
                projectiles: vec![(7, ProjectileItem::Particle(0))],
                ..BlendData::default()
            };
            (s, d)
        };
        let (ps, pd) = mk(0.0);
        let (ns, nd) = mk(2.0);
        assert_eq!(blend(&ps, &pd, &ns, &nd, 0.5).particles[0].center.x, 1.0);
    }

    #[test]
    fn a_bullet_sprite_lerps_and_an_entity_sprite_does_not() {
        let build = |x: f32| {
            let mut s = RenderScene::empty((64, 64));
            s.sprites.push(sprite(Vec3::new(x, 0.0, 0.0)));
            s.sprites.push(sprite(Vec3::new(x, 1.0, 0.0)));
            let d = BlendData {
                epoch: 1,
                sprites: vec![None, None],
                bullets: vec![(key(E1, 0), 1)],
                ..BlendData::default()
            };
            (s, d)
        };
        let (ps, pd) = build(0.0);
        let (ns, nd) = build(2.0);
        let out = blend(&ps, &pd, &ns, &nd, 0.5);
        assert_eq!(out.sprites[1].center.x, 1.0);
        assert_eq!(out.sprites[0], ns.sprites[0]);
    }

    /// An orthographic camera over the focus `(x, y)`, one unit of depth out, and its drawn scene.
    fn ortho_tick(x: f32, y: f32, height: f32) -> (RenderScene, BlendData) {
        let model = Mat4::from_translation(Vec3::new(x, y, 10.0));
        let half = height * 0.5;
        let mut scene = RenderScene::empty((64, 64));
        scene.camera = RenderCamera {
            view: model.inverse(),
            projection: Mat4::orthographic_rh(-half, half, -half, half, 0.1, 100.0),
            position: Vec3::new(x, y, 10.0),
        };
        let data = BlendData {
            epoch: 1,
            poses: vec![(E1, model)],
            camera: Some(CameraBlend {
                key: E1,
                model,
                fov_y_deg: None,
                ortho_height: Some(height),
                near: 0.1,
                far: 100.0,
                aspect: 1.0,
            }),
            ..BlendData::default()
        };
        (scene, data)
    }

    #[test]
    fn camera_midpoint_orthographic_height() {
        let (ps, pd) = ortho_tick(0.0, 0.0, 12.0);
        let (ns, nd) = ortho_tick(0.0, 0.0, 8.0);
        let out = blend(&ps, &pd, &ns, &nd, 0.5);
        let want = Mat4::orthographic_rh(-5.0, 5.0, -5.0, 5.0, 0.1, 100.0);
        assert_eq!(out.camera.projection, want);
    }

    #[test]
    fn equal_orthographic_heights_keep_the_newer_projection() {
        let (ps, pd) = ortho_tick(0.0, 0.0, 12.0);
        let (mut ns, nd) = ortho_tick(2.0, 0.0, 12.0);
        // Not what the blend would rebuild, so a rebuild would show.
        ns.camera.projection.x_axis.x *= 1.5;
        let out = blend(&ps, &pd, &ns, &nd, 0.5);
        assert_eq!(out.camera.position, Vec3::new(1.0, 0.0, 10.0));
        assert_eq!(out.camera.projection, ns.camera.projection);
    }

    #[test]
    fn a_point_under_a_pixel_stays_there_while_focus_and_height_change() {
        let ndc = [0.5, -0.4];
        let (h0, h1) = (12.0, 8.0);
        let (x1, y1) = (ndc[0] * (h0 - h1) * 0.5, ndc[1] * (h0 - h1) * 0.5);
        let point = Vec3::new(ndc[0] * h0 * 0.5, ndc[1] * h0 * 0.5, 0.0);
        let (ps, pd) = ortho_tick(0.0, 0.0, h0);
        let (ns, nd) = ortho_tick(x1, y1, h1);
        for alpha in [0.25, 0.5, 0.75] {
            let camera = blend(&ps, &pd, &ns, &nd, alpha).camera;
            let drawn = (camera.projection * camera.view).project_point3(point);
            assert!(
                (drawn.x - ndc[0]).abs() < 1e-5 && (drawn.y - ndc[1]).abs() < 1e-5,
                "alpha {alpha}: {drawn}"
            );
        }
    }

    #[test]
    fn frames_between_two_ticks_inside_the_limits_stay_inside() {
        // Zooming out on the right edge of a map that ends at x = 20: both ticks touch it.
        let (ps, pd) = ortho_tick(16.0, 0.0, 8.0);
        let (ns, nd) = ortho_tick(14.0, 0.0, 12.0);
        for alpha in [0.25, 0.5, 0.75] {
            let camera = blend(&ps, &pd, &ns, &nd, alpha).camera;
            let right = camera.position.x + 1.0 / camera.projection.x_axis.x;
            assert!(right <= 20.0 + 1e-4, "alpha {alpha}: {right}");
        }
    }

    #[test]
    fn a_change_of_aspect_takes_the_newer_tick() {
        let (ps, pd) = ortho_tick(16.0, 0.0, 8.0);
        let (ns, mut nd) = ortho_tick(14.0, 0.0, 12.0);
        nd.camera.as_mut().expect("a camera").aspect = 2.0;
        let out = blend(&ps, &pd, &ns, &nd, 0.5);
        assert_eq!(out.camera, ns.camera);
    }

    fn view_data(name: &str, camera: RenderCamera) -> crate::scene::RenderViewData {
        crate::scene::RenderViewData {
            name: name.into(),
            size: (64, 64),
            camera,
            layers: u32::MAX,
            lights: u32::MAX,
            sun: true,
            background: None,
            unlit: false,
            fog: true,
            post: crate::scene::ViewPost::Scene,
            screen_effects: Vec::new(),
        }
    }

    fn view_camera(key: EntityId, x: f32, fov: Option<f32>) -> CameraBlend {
        CameraBlend {
            key,
            model: at(x),
            fov_y_deg: fov,
            ortho_height: None,
            near: 0.1,
            far: 100.0,
            aspect: 1.0,
        }
    }

    fn view_ticks(
        prev_views: Vec<Option<CameraBlend>>,
        next_views: Vec<Option<CameraBlend>>,
    ) -> (RenderScene, BlendData, RenderScene, BlendData) {
        let mut ps = RenderScene::empty((64, 64));
        let mut ns = RenderScene::empty((64, 64));
        let drawn = |c: &Option<CameraBlend>, name: &str| {
            let c = c.unwrap();
            view_data(
                name,
                RenderCamera {
                    view: c.model.inverse(),
                    projection: Mat4::IDENTITY,
                    position: c.model.w_axis.truncate(),
                },
            )
        };
        ps.views = prev_views.iter().map(|c| drawn(c, "v")).collect();
        ns.views = next_views.iter().map(|c| drawn(c, "v")).collect();
        let pd = BlendData {
            epoch: 1,
            views: prev_views,
            ..BlendData::default()
        };
        let nd = BlendData {
            epoch: 1,
            views: next_views,
            ..BlendData::default()
        };
        (ps, pd, ns, nd)
    }

    #[test]
    fn view_camera_midpoint_position_and_fov() {
        let (ps, pd, ns, nd) = view_ticks(
            vec![Some(view_camera(E1, 0.0, Some(60.0)))],
            vec![Some(view_camera(E1, 2.0, Some(90.0)))],
        );
        let out = blend(&ps, &pd, &ns, &nd, 0.5);
        let cam = out.views[0].camera;
        assert_eq!(cam.position, Vec3::new(1.0, 0.0, 0.0));
        assert!(cam.view.abs_diff_eq(at(1.0).inverse(), 1e-6));
        let want = Mat4::perspective_rh(75f32.to_radians(), 1.0, 0.1, 100.0);
        assert!(cam.projection.abs_diff_eq(want, 1e-5));
        assert_eq!(out.camera, ns.camera);
    }

    #[test]
    fn a_snapped_view_camera_takes_next() {
        let (ps, pd, ns, mut nd) = view_ticks(
            vec![Some(view_camera(E1, 0.0, Some(60.0)))],
            vec![Some(view_camera(E1, 2.0, Some(60.0)))],
        );
        nd.snaps = vec![E1];
        let out = blend(&ps, &pd, &ns, &nd, 0.5);
        assert_eq!(out.views[0].camera, ns.views[0].camera);
    }

    #[test]
    fn a_view_camera_pairs_by_key_not_slot() {
        let (ps, pd, ns, nd) = view_ticks(
            vec![
                Some(view_camera(E1, 0.0, None)),
                Some(view_camera(E2, 4.0, None)),
            ],
            vec![Some(view_camera(E2, 6.0, None))],
        );
        let out = blend(&ps, &pd, &ns, &nd, 0.5);
        assert_eq!(out.views[0].camera.position, Vec3::new(5.0, 0.0, 0.0));
    }

    #[test]
    fn an_orthographic_view_keeps_next_projection() {
        let (ps, pd, mut ns, nd) = view_ticks(
            vec![Some(view_camera(E1, 0.0, None))],
            vec![Some(view_camera(E1, 2.0, None))],
        );
        ns.views[0].camera.projection = Mat4::orthographic_rh(-1.0, 1.0, -1.0, 1.0, 0.1, 10.0);
        let out = blend(&ps, &pd, &ns, &nd, 0.5);
        assert_eq!(
            out.views[0].camera.projection,
            ns.views[0].camera.projection
        );
        assert_eq!(out.views[0].camera.position.x, 1.0);
    }

    fn layered_ticks(x_prev: f32, x_next: f32) -> (RenderScene, BlendData, RenderScene, BlendData) {
        let layered = |x: f32| {
            let mut source = RenderScene::empty((64, 64));
            source.meshes.push(mesh(at(x)));
            let mut outer = RenderScene::empty((64, 64));
            outer.layered = Some(Box::new(crate::layers::LayeredSource {
                scene: source,
                masks: crate::layers::LayerMasks::default(),
            }));
            outer
        };
        let data = |x: f32| BlendData {
            epoch: 1,
            poses: vec![(E1, at(x))],
            layered: Some(Box::new(BlendData {
                meshes: vec![Some(E1)].into(),
                ..BlendData::default()
            })),
            ..BlendData::default()
        };
        (layered(x_prev), data(x_prev), layered(x_next), data(x_next))
    }

    #[test]
    fn a_layered_source_item_lands_halfway() {
        let (ps, pd, ns, nd) = layered_ticks(0.0, 2.0);
        let out = blend(&ps, &pd, &ns, &nd, 0.5);
        let source = out.layered.as_ref().unwrap();
        assert_eq!(source.scene.meshes[0].model.w_axis.x, 1.0);
        assert!(out.meshes.is_empty());
    }

    #[test]
    fn a_layered_source_in_one_tick_only_is_left_as_next() {
        let (ps, pd, ns, nd) = layered_ticks(0.0, 2.0);
        let mut ps = ps;
        ps.layered = None;
        let mut pd = pd;
        pd.layered = None;
        let out = blend(&ps, &pd, &ns, &nd, 0.5);
        assert_eq!(out.layered, ns.layered);
    }

    #[test]
    fn alpha_one_is_next_with_views_and_layers() {
        let (ps, pd, mut ns, mut nd) = layered_ticks(0.0, 2.0);
        ns.views = vec![view_data("v", ns.camera)];
        nd.views = vec![Some(view_camera(E1, 2.0, Some(60.0)))];
        let mut pd = pd;
        pd.views = vec![Some(view_camera(E1, 0.0, Some(60.0)))];
        assert_eq!(blend(&ps, &pd, &ns, &nd, 1.0), ns);
    }
}
