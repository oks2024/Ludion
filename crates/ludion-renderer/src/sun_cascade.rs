//! Sun shadow cascades: the camera-fitted orthographic boxes a sun with `cascades` renders and
//! samples, as plain `Copy` data.
//!
//! Pure CPU and deterministic: [`fit_sun_cascades`] is a function of the [`RenderScene`] (camera, sun,
//! post), the [`QualityParams`] and whether shafts run this frame. Every transcendental goes through
//! `ludion_core::math`.
//!
//! # Splits
//!
//! With `n` the camera near and `d_max = min(shadow_distance, camera far)`, N cascades split the view
//! depth range `[n, d_max]` at the practical scheme
//! `C_i = λ·n·(d_max/n)^(i/N) + (1−λ)·(n + (d_max − n)·i/N)`, `λ =` [`SUN_CASCADE_LAMBDA`]. The
//! authored `cascade_splits` (fractions of `shadow_distance`) apply only when N equals the authored
//! count; a quality-reduced N re-fits with the practical scheme. On a frame with shafts the last far
//! bound reaches `max(d_max, min(3 / fog_density, camera far))` (the ray-march reach); the inner
//! splits never change.
//!
//! # The fit
//!
//! Each slice's eight frustum corners are unprojected through the camera's inverse projection, so the
//! fit holds for a perspective and an orthographic camera alike. The bounding sphere is measured in
//! **view space** — its radius depends on neither the camera's position nor its yaw — and only its
//! centre goes to world. The box is that sphere plus one texel of margin per side, and its centre is
//! snapped to the texel lattice of a light rotation fixed per sun, so texel edges sit at fixed world
//! positions as the camera moves and shadow edges do not shimmer. The margin keeps the snapped box
//! covering the whole sphere. The depth range is centred on the cascade, half
//! of `shadow_far − shadow_near` to each side (the anchored box's convention), widened to contain the
//! sphere.
//!
//! # Picking
//!
//! A fragment picks the first cascade whose `far` exceeds its view depth (`near`/`far` are view
//! depths in metres).
//!
//! # Atlas
//!
//! The cascades share one depth texture of `shadow_map_size`-edge tiles, laid out row-major by
//! [`sun_atlas_grid`]: 1×1, 2×1 or 2×2. A three-cascade atlas leaves its last tile cleared.

use ludion_core::math::glam::{Mat4, Vec3};
use ludion_core::math::powf;

use crate::cull::{
    Aabb, AssetBounds, CullVolume, Frustum, cull, local_bounds, scene_instance_bounds,
};
use crate::graph::PostChain;
use crate::lattice::lattice;
use crate::quality::{MAX_SUN_CASCADES, Quality, QualityParams};
use crate::scene::{MeshInstance, MeshShape, RenderCamera, RenderScene, SunCascadeConfig};

/// Blend of the logarithmic and uniform split schemes: `1` is fully logarithmic.
pub const SUN_CASCADE_LAMBDA: f32 = 0.75;

/// World metres per shadow texel of the default 40 m anchored box at 2048². The authored bias holds
/// the same number of texels in every cascade, so a cascade's bias scales by its texel over this.
pub const SUN_CASCADE_BIAS_TEXEL: f32 = 80.0 / 2048.0;

/// Smallest shadow map edge the fit accepts: below it the one-texel margin is the whole box.
pub const SUN_CASCADE_MIN_TILE: u32 = 4;

/// Mirrors `MAX_PENUMBRA_TEXELS` in `shaders/snippets/shadow_bindings.wgsl`: the widest PCSS search
/// and filter radius, in texels.
const MAX_PENUMBRA_TEXELS: f32 = 16.0;

/// Texels the caster box reaches past a cascade's receiver footprint: the PCSS filter radius, plus
/// the gather ring's ±1 offset and 2×2 footprint, a PCF reach up to 5×5, and one texel of rounding.
/// A caster beyond it writes only texels no filter tap reads.
const SUN_CASCADE_CASTER_MARGIN_TEXELS: f32 = MAX_PENUMBRA_TEXELS + 4.0;

/// Mirrors `QUAD_PAD` in `shaders/snippets/quad.wgsl`: a particle's quad is drawn this much larger
/// than its disc or capsule.
const QUAD_PAD: f32 = 1.05;

/// One fitted cascade.
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub struct SunCascade {
    /// World→light-clip matrix of the cascade's box, wgpu 0..1 depth.
    pub light_space: Mat4,
    /// World→light-clip matrix of the box the cull keeps the cascade's casters with: `light_space`
    /// narrowed in xy to the light-space footprint of every point that reads this cascade, plus every
    /// filter tap's reach. The points are on-screen fragments; shafts march points from the eye
    /// (slice 0 reaches down to view depth 0); shadowed particle centres and wrap-lifted points,
    /// within the frame's lookup pad of a frustum point (the region grows by it in depth
    /// and xy). Equal to `light_space` where no narrowing applies: the `sun_cascades` debug view,
    /// every cascade under a shadowed rain (its drops have no cheap bound), and cascade 0 on a frame
    /// with a viewmodel mesh.
    pub caster_space: Mat4,
    /// View depth, in metres, where the slice starts.
    pub near: f32,
    /// View depth, in metres, where the slice ends.
    pub far: f32,
    /// World metres per shadow texel.
    pub texel: f32,
    /// Depth extent of the box (`depth_far − depth_near`, metres), for converting a world-unit bias.
    pub depth_range: f32,
}

/// The cascades of one frame; slots `count..` are [`Default`].
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct SunCascades {
    /// How many of `cascades` are fitted, `1..=`[`MAX_SUN_CASCADES`].
    pub count: u32,
    /// Nearest slice first.
    pub cascades: [SunCascade; MAX_SUN_CASCADES as usize],
}

/// The atlas grid of `count` cascades as `(columns, rows)`; `count` clamps into
/// `1..=`[`MAX_SUN_CASCADES`].
pub fn sun_atlas_grid(count: u32) -> (u32, u32) {
    match count.clamp(1, MAX_SUN_CASCADES) {
        1 => (1, 1),
        2 => (2, 1),
        _ => (2, 2),
    }
}

/// The `(column, row)` of cascade `index` in the atlas of `count` cascades.
pub fn sun_atlas_tile(count: u32, index: u32) -> (u32, u32) {
    let (columns, _) = sun_atlas_grid(count);
    (index % columns, index / columns)
}

/// A camera's unprojected near and far corner rings and its view-depth range.
pub(crate) struct CascadeCamera {
    near_corners: [Vec3; 4],
    far_corners: [Vec3; 4],
    near: f32,
    far: f32,
}

/// Unprojects `camera`'s near and far rings, or `None` unless its view-depth range is finite with
/// `0 < near < far`: the one test that decides whether cascades can be fitted to a camera.
pub(crate) fn cascade_camera(camera: &RenderCamera) -> Option<CascadeCamera> {
    let inverse_projection = camera.projection.inverse();
    let unproject = |x: f32, y: f32, z: f32| inverse_projection.project_point3(Vec3::new(x, y, z));
    let near_corners =
        [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)].map(|(x, y)| unproject(x, y, 0.0));
    let far_corners =
        [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)].map(|(x, y)| unproject(x, y, 1.0));
    let near = -near_corners[0].z;
    let far = -far_corners[0].z;
    (near.is_finite() && far.is_finite() && 0.0 < near && near < far).then_some(CascadeCamera {
        near_corners,
        far_corners,
        near,
        far,
    })
}

/// Fits the sun's cascades to the frame's camera, or `None` when the scene has no sun, the sun
/// authors no `cascades`, the shadow map is too small, or the camera's range is degenerate.
/// `shafts` is whether the frame runs the shafts pass.
pub fn fit_sun_cascades(
    scene: &RenderScene,
    quality: &QualityParams,
    shafts: bool,
) -> Option<SunCascades> {
    let sun = scene.sun.as_ref()?;
    let config = sun.cascades?;
    let tile = quality.shadow_map_size;
    if tile < SUN_CASCADE_MIN_TILE {
        return None;
    }
    let count = quality.sun_cascade_count(Some(config.count))?;

    let camera = &scene.camera;
    let CascadeCamera {
        near_corners,
        far_corners,
        near: camera_near,
        far: camera_far,
    } = cascade_camera(camera)?;

    let fog = scene.post.as_ref().map_or(0.0, |post| post.fog_density);
    let bounds = split_depths(&config, count, camera_near, camera_far, shafts, fog);

    let rotation = sun_rotation(sun.direction);
    let origin_light = along_light(rotation, scene.origin);
    let view_to_world = camera.view.inverse();

    // Full drawn box: the debug view (it tints by the boxes), a shadowed rain (every cascade, drops with
    // no cheap bound), and cascade 0 under a viewmodel (its lens reads outside the near slice). Every
    // other cascade narrows to its slice's region plus the lookup pad.
    let full_boxes =
        scene.debug_view == Some(crate::DebugView::SunCascades) || shadowed_rain(scene);
    let viewmodel = scene.meshes.iter().any(|mesh| mesh.viewmodel);
    let pad = shadow_lookup_pad(scene);

    let mut out = SunCascades {
        count,
        cascades: [SunCascade::default(); MAX_SUN_CASCADES as usize],
    };
    for index in 0..count as usize {
        let (near, far) = (bounds[index], bounds[index + 1]);
        let corners = slice_corners(
            &near_corners,
            &far_corners,
            camera_near,
            camera_far,
            near,
            far,
        );
        // A fragment in the last tenth of the previous slice also reads this cascade; slice 0 starts
        // at the eye, where the shafts' march begins.
        let start = if index == 0 {
            0.0
        } else {
            near - 0.1 * (bounds[index] - bounds[index - 1])
        };
        // A point within `pad` of a frustum point at view depth d has its depth within `pad` of d.
        // Depth 0 is the eye (perspective) or the near rectangle moved to the eye plane (orthographic),
        // so the extrapolated corners stay inside the frustum's cone.
        let receivers = CasterRegion {
            corners: slice_corners(
                &near_corners,
                &far_corners,
                camera_near,
                camera_far,
                (start - pad).clamp(0.0, camera_far),
                (far + pad).clamp(camera_near, camera_far),
            ),
            pad,
        };
        let full_box = full_boxes || (viewmodel && index == 0);
        out.cascades[index] = fit_cascade(
            &corners,
            (!full_box).then_some(&receivers),
            near,
            far,
            &config,
            rotation,
            origin_light,
            view_to_world,
            tile,
        );
    }
    Some(out)
}

/// `origin` along the light's x and y, in `f64`: what anchors the texel grid at the world's zero.
fn along_light(rotation: Mat4, origin: Vec3) -> [f64; 2] {
    [0, 1].map(|row| {
        rotation
            .row(row)
            .truncate()
            .as_dvec3()
            .dot(origin.as_dvec3())
    })
}

/// The world-to-light rotation the cascades are fitted in: `up` is Z for a near-vertical sun, else Y.
fn sun_rotation(direction: Vec3) -> Mat4 {
    let up = if direction.y.abs() > 0.999 {
        Vec3::Z
    } else {
        Vec3::Y
    };
    Mat4::look_to_rh(Vec3::ZERO, direction, up)
}

/// The camera region whose points read one cascade: view-space corners of a slice, and how far, in
/// world metres, a looked-up point may sit outside it.
struct CasterRegion {
    corners: [Vec3; 8],
    pad: f32,
}

/// How far, in world metres, a sun-shadow lookup made for a visible pixel can sit from a camera-frustum
/// point: the largest of a shadowed particle's quad half-diagonal (its tap is at the centre, a visible
/// pixel anywhere on the quad) and a wrap instance's band lift (at most `2·(ex + ey + ez)` of its
/// world half-extents, `wrap_lift` in `mesh.wgsl`). Viewmodel particles and meshes are left out: they
/// take no particle tap, and a viewmodel keeps cascade 0's full box.
fn shadow_lookup_pad(scene: &RenderScene) -> f32 {
    let particles = scene
        .particles
        .iter()
        .filter(|p| p.lit && p.shadowed && !p.viewmodel)
        .map(|p| {
            let along = p.size + p.streak.length();
            0.5 * QUAD_PAD * (p.size * p.size + along * along).sqrt()
        });
    // The half-extents the instance packer writes (`instance_normal_lanes`), asset bounds computed once
    // per asset a wrap instance uses. A lit blended part runs `wrap_band` like an opaque mesh.
    let mut asset_bounds: Vec<Option<AssetBounds>> = vec![None; scene.mesh_assets.len()];
    let blended = scene
        .blended
        .iter()
        .filter(|part| part.lit)
        .map(|part| &part.instance);
    let wraps: Vec<f32> = scene
        .meshes
        .iter()
        .chain(blended)
        .filter(|mesh| !mesh.viewmodel && !mesh.wrap.is_nan() && mesh.wrap > 0.0)
        .map(|mesh| wrap_lift_extent(scene, &mut asset_bounds, mesh))
        .collect();
    // A NaN size is unbounded: an infinite pad keeps the drawn box.
    particles
        .chain(wraps)
        .map(|r| if r.is_nan() { f32::INFINITY } else { r })
        .fold(0.0, f32::max)
}

/// `2·(ex + ey + ez)` of `mesh`'s world half-extents: the farthest a wrap band lifts its lookup point.
fn wrap_lift_extent(
    scene: &RenderScene,
    asset_bounds: &mut [Option<AssetBounds>],
    mesh: &MeshInstance,
) -> f32 {
    let local = match mesh.shape {
        MeshShape::Asset(i) => scene.mesh_assets.get(i).and_then(|asset| {
            asset_bounds[i]
                .get_or_insert_with(|| AssetBounds::of_mesh(asset))
                .local
        }),
        shape => local_bounds(shape, &[]),
    };
    let half = local
        .map(|local| local.transformed(&mesh.model))
        .filter(Aabb::is_finite)
        .map_or(Vec3::ZERO, |b| (b.max - b.min) * 0.5);
    2.0 * (half.x + half.y + half.z)
}

/// Whether the frame draws a rain whose drops and splashes take a sun shadow tap.
fn shadowed_rain(scene: &RenderScene) -> bool {
    scene.rain.as_ref().is_some_and(|rain| rain.shadowed)
}

/// The caster indices each fitted cascade keeps, nearest cascade first, by culling `caster_bounds`
/// (per instance, as `cull::instance_bounds` returns them) against its caster box.
///
/// [`sun_cascade_stats`] calls this for the profile panel, and it is the oracle the GPU cull's cascade
/// views are tested against: the draw and the panel keep the same casters.
pub(crate) fn sun_cascade_casters(
    fit: &SunCascades,
    caster_bounds: &[Option<Aabb>],
) -> Vec<Vec<u32>> {
    fit.cascades[..fit.count as usize]
        .iter()
        .map(|cascade| {
            let volume = CullVolume::Frustum(Frustum::from_view_proj(cascade.caster_space));
            cull(caster_bounds, &volume)
        })
        .collect()
}

/// What the frame's sun cascades decided, for the profile report.
#[derive(Clone, PartialEq, Debug, Default)]
pub struct SunCascadeStats {
    /// The cascade count the sun authors, 0 for a sun without `cascades` or a sunless scene.
    pub authored: u32,
    /// The cascades fitted this frame: `min(authored, the quality cap)`, 0 when none ran.
    pub count: u32,
    /// The edge of one cascade's shadow tile in texels, 0 when none ran.
    pub tile: u32,
    /// One entry per fitted cascade, nearest first.
    pub cascades: Vec<SunCascadeStat>,
}

/// One fitted cascade, as the profile reports it.
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub struct SunCascadeStat {
    /// View depth, in metres, where the slice starts.
    pub near: f32,
    /// View depth, in metres, where the slice ends.
    pub far: f32,
    /// World metres per shadow texel.
    pub texel: f32,
    /// Instances the cascade's box keeps for the shadow pass.
    pub casters: u32,
}

/// Fits the frame's cascades and returns only what was decided — the profile panel, with the boxes
/// themselves dropped.
///
/// This is the profile driver's entry point (`ludion_engine::profile`): it does the fit and the
/// per-cascade cull the renderer's per-frame prologue does, over bounds computed on the CPU from the
/// scene's mesh assets, and needs no GPU adapter. Deliberately a separate call rather than a hook
/// inside [`Renderer::render`](crate::Renderer::render): a profiler must never make the path it
/// measures pay for being measured.
pub fn sun_cascade_stats(
    scene: &RenderScene,
    quality: &Quality,
    params: &QualityParams,
) -> SunCascadeStats {
    let authored = scene
        .sun
        .as_ref()
        .and_then(|sun| sun.cascades)
        .map_or(0, |config| config.count);
    let chain = PostChain::for_scene(scene).masked(quality, params);
    let fit = chain
        .sun_cascades
        .and_then(|_| fit_sun_cascades(scene, params, chain.shafts));
    let Some(fit) = fit else {
        return SunCascadeStats {
            authored,
            ..SunCascadeStats::default()
        };
    };
    let asset_bounds: Vec<AssetBounds> = scene
        .mesh_assets
        .iter()
        .map(|asset| AssetBounds::of_mesh(asset))
        .collect();
    let caster_bounds = scene_instance_bounds(scene, &asset_bounds);
    let casters = sun_cascade_casters(&fit, &caster_bounds);
    SunCascadeStats {
        authored,
        count: fit.count,
        tile: params.shadow_map_size,
        cascades: fit.cascades[..fit.count as usize]
            .iter()
            .zip(&casters)
            .map(|(cascade, kept)| SunCascadeStat {
                near: cascade.near,
                far: cascade.far,
                texel: cascade.texel,
                casters: kept.len() as u32,
            })
            .collect(),
    }
}

/// The `count + 1` view-depth bounds `[near, c_1, …, last far]`, strictly ascending.
fn split_depths(
    config: &SunCascadeConfig,
    count: u32,
    camera_near: f32,
    camera_far: f32,
    shafts: bool,
    fog_density: f32,
) -> [f32; MAX_SUN_CASCADES as usize + 1] {
    let distance = if config.shadow_distance.is_finite() && config.shadow_distance > 0.0 {
        config.shadow_distance
    } else {
        100.0
    };
    // The chain already said cascades, so a distance short of the camera's near yields a sliver that
    // fades to lit rather than a fit failure that swaps in the anchored box.
    let d_max = distance.min(camera_far).max(camera_near * (1.0 + 1e-3));
    let last = if shafts && fog_density > 0.0 {
        d_max.max((3.0 / fog_density).min(camera_far))
    } else {
        d_max
    };

    let n = count as usize;
    let mut bounds = [0.0; MAX_SUN_CASCADES as usize + 1];
    bounds[0] = camera_near;
    // The authored splits apply only to the authored count, and only while they stay inside the
    // range actually covered (a camera far plane can cut `shadow_distance` short).
    let authored = config
        .splits
        .filter(|_| config.count as usize == n && n > 1)
        .map(|splits| splits.map(|fraction| fraction * distance))
        .filter(|inner| {
            inner[..n - 1]
                .iter()
                .all(|depth| *depth > camera_near && *depth < d_max)
        });
    for i in 1..n {
        bounds[i] = match authored {
            Some(inner) => inner[i - 1],
            None => {
                let t = i as f32 / n as f32;
                SUN_CASCADE_LAMBDA * camera_near * powf(d_max / camera_near, t)
                    + (1.0 - SUN_CASCADE_LAMBDA) * (camera_near + (d_max - camera_near) * t)
            }
        };
    }
    bounds[n] = last;
    bounds
}

/// The eight view-space corners of the slice between view depths `near` and `far`: the camera's
/// near and far corner rings interpolated per edge, which is exact for a perspective and an
/// orthographic camera.
fn slice_corners(
    near_corners: &[Vec3; 4],
    far_corners: &[Vec3; 4],
    camera_near: f32,
    camera_far: f32,
    near: f32,
    far: f32,
) -> [Vec3; 8] {
    let at = |depth: f32, corner: usize| {
        let t = (depth - camera_near) / (camera_far - camera_near);
        near_corners[corner] + (far_corners[corner] - near_corners[corner]) * t
    };
    std::array::from_fn(|i| at(if i < 4 { near } else { far }, i % 4))
}

/// One cascade's box: the slice's view-space bounding sphere, snapped to the world's texel lattice of
/// `rotation`. Its caster box narrows that box in xy to the light-space footprint of `receivers`
/// (the region whose points read the cascade) plus its pad and
/// [`SUN_CASCADE_CASTER_MARGIN_TEXELS`], over the same depth range; `None`, or an empty intersection
/// (which a fitted slice never yields), keeps the drawn box.
#[allow(clippy::too_many_arguments)]
fn fit_cascade(
    corners: &[Vec3; 8],
    receivers: Option<&CasterRegion>,
    near: f32,
    far: f32,
    config: &SunCascadeConfig,
    rotation: Mat4,
    origin_light: [f64; 2],
    view_to_world: Mat4,
    tile: u32,
) -> SunCascade {
    let centre = corners.iter().copied().sum::<Vec3>() / 8.0;
    let radius = corners
        .iter()
        .map(|corner| (*corner - centre).length())
        .fold(0.0, f32::max);

    // One texel of margin per side, so a snap of less than a texel never uncovers the sphere.
    let texel = 2.0 * radius / (tile - 2) as f32;
    let half = texel * tile as f32 * 0.5;

    let light = rotation.transform_point3(view_to_world.transform_point3(centre));
    let snap = |v: f32, origin: f64| {
        let phase = lattice(origin, texel).1;
        ((v + phase) / texel).floor() * texel - phase
    };
    let snapped_x = snap(light.x, origin_light[0]);
    let snapped_y = snap(light.y, origin_light[1]);

    let depth = -light.z;
    let reach = (0.5 * (config.shadow_far - config.shadow_near)).max(radius);
    let depth_near = depth - reach;
    let depth_far = depth + reach;
    let projection = Mat4::orthographic_rh(
        snapped_x - half,
        snapped_x + half,
        snapped_y - half,
        snapped_y + half,
        depth_near,
        depth_far,
    );
    let light_space = projection * rotation;
    let caster_space = receivers
        .and_then(|receivers| {
            let margin = receivers.pad + SUN_CASCADE_CASTER_MARGIN_TEXELS * texel;
            let (mut x0, mut y0) = (snapped_x - half, snapped_y - half);
            let (mut x1, mut y1) = (snapped_x + half, snapped_y + half);
            let (mut rx0, mut ry0, mut rx1, mut ry1) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
            for corner in &receivers.corners {
                let light = rotation.transform_point3(view_to_world.transform_point3(*corner));
                rx0 = rx0.min(light.x);
                ry0 = ry0.min(light.y);
                rx1 = rx1.max(light.x);
                ry1 = ry1.max(light.y);
            }
            x0 = x0.max(rx0 - margin);
            y0 = y0.max(ry0 - margin);
            x1 = x1.min(rx1 + margin);
            y1 = y1.min(ry1 + margin);
            (x0 < x1 && y0 < y1)
                .then(|| Mat4::orthographic_rh(x0, x1, y0, y1, depth_near, depth_far) * rotation)
        })
        .unwrap_or(light_space);
    SunCascade {
        light_space,
        caster_space,
        near,
        far,
        texel,
        depth_range: depth_far - depth_near,
    }
}

/// The caster boxes the on-screen fragments alone would give (the region from the camera's near
/// plane, no lookup pad, no apex): the oracle the lookup tests show a hole against.
#[cfg(test)]
pub(crate) fn fragment_only_caster_spaces(
    scene: &RenderScene,
    fit: &SunCascades,
    tile: u32,
) -> Vec<Mat4> {
    let camera = cascade_camera(&scene.camera).expect("a camera");
    let sun = scene.sun.as_ref().expect("a sun");
    let config = sun.cascades.expect("cascades");
    let rotation = sun_rotation(sun.direction);
    let view_to_world = scene.camera.view.inverse();
    let corners = |near: f32, far: f32| {
        slice_corners(
            &camera.near_corners,
            &camera.far_corners,
            camera.near,
            camera.far,
            near,
            far,
        )
    };
    (0..fit.count as usize)
        .map(|i| {
            let cascade = &fit.cascades[i];
            let band = if i == 0 {
                0.0
            } else {
                0.1 * (cascade.near - fit.cascades[i - 1].near)
            };
            let receivers = CasterRegion {
                corners: corners(
                    (cascade.near - band).clamp(camera.near, camera.far),
                    cascade.far.clamp(camera.near, camera.far),
                ),
                pad: 0.0,
            };
            fit_cascade(
                &corners(cascade.near, cascade.far),
                Some(&receivers),
                cascade.near,
                cascade.far,
                &config,
                rotation,
                along_light(rotation, scene.origin),
                view_to_world,
                tile,
            )
            .caster_space
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cull::instance_bounds;
    use crate::scene::{PostData, RenderCamera, SunData, aspect_ratio};

    #[test]
    fn the_atlas_grid_is_row_major_and_clamps() {
        let grids: Vec<_> = (0..=5).map(sun_atlas_grid).collect();
        assert_eq!(grids, [(1, 1), (1, 1), (2, 1), (2, 2), (2, 2), (2, 2)]);
    }

    #[test]
    fn four_cascade_tiles_fill_the_grid_row_major() {
        let tiles: Vec<_> = (0..4).map(|i| sun_atlas_tile(4, i)).collect();
        assert_eq!(tiles, [(0, 0), (1, 0), (0, 1), (1, 1)]);
        assert_eq!(sun_atlas_tile(2, 1), (1, 0));
    }

    const EXTENT: (u32, u32) = (1920, 1080);

    fn config(count: u32, distance: f32, splits: Option<[f32; 3]>) -> SunCascadeConfig {
        SunCascadeConfig {
            count,
            shadow_distance: distance,
            splits,
            shadow_near: -60.0,
            shadow_far: 60.0,
        }
    }

    fn scene_with(cascades: Option<SunCascadeConfig>) -> RenderScene {
        let mut scene = RenderScene::empty(EXTENT);
        scene.camera = RenderCamera {
            view: Mat4::look_at_rh(Vec3::ZERO, -Vec3::Z, Vec3::Y),
            projection: Mat4::perspective_rh(
                60.0_f32.to_radians(),
                aspect_ratio(EXTENT),
                0.1,
                1000.0,
            ),
            position: Vec3::ZERO,
        };
        scene.sun = Some(SunData {
            direction: Vec3::new(0.3, -0.75, 0.55).normalize(),
            color: Vec3::ONE,
            light_space: Mat4::IDENTITY,
            bias: 0.0,
            angular_radius: 0.0,
            cascades,
        });
        scene
    }

    fn move_camera(scene: &mut RenderScene, view: Mat4) {
        scene.camera.view = view;
        scene.camera.position = view.inverse().transform_point3(Vec3::ZERO);
    }

    fn fit(scene: &RenderScene, quality: &QualityParams, shafts: bool) -> SunCascades {
        fit_sun_cascades(scene, quality, shafts).expect("a fit")
    }

    fn fars(fit: &SunCascades) -> Vec<f32> {
        fit.cascades[..fit.count as usize]
            .iter()
            .map(|c| c.far)
            .collect()
    }

    #[test]
    fn no_sun_or_no_cascades_is_none() {
        let mut scene = scene_with(None);
        assert!(fit_sun_cascades(&scene, &QualityParams::FULL, false).is_none());
        scene.sun = None;
        assert!(fit_sun_cascades(&scene, &QualityParams::FULL, false).is_none());
        let scene = scene_with(Some(config(4, 100.0, None)));
        let tiny = QualityParams {
            shadow_map_size: 0,
            ..QualityParams::FULL
        };
        assert!(fit_sun_cascades(&scene, &tiny, false).is_none());
    }

    #[test]
    fn four_cascades_tile_the_range() {
        let scene = scene_with(Some(config(4, 100.0, None)));
        let fit = fit(&scene, &QualityParams::FULL, false);
        assert_eq!(fit.count, 4);
        assert!((fit.cascades[0].near - 0.1).abs() < 1e-5);
        for pair in fit.cascades[..4].windows(2) {
            assert_eq!(pair[0].far, pair[1].near);
            assert!(pair[0].near < pair[0].far);
        }
        assert!(fit.cascades[3].near < fit.cascades[3].far);
        assert_eq!(fit.cascades[3].far, 100.0);
    }

    #[test]
    fn authored_splits_are_fractions_of_the_distance() {
        let scene = scene_with(Some(config(4, 60.0, Some([0.06, 0.15, 0.4]))));
        let fit = fit(&scene, &QualityParams::FULL, false);
        for (got, want) in fars(&fit).iter().zip([3.6, 9.0, 24.0, 60.0]) {
            assert!((got - want).abs() < 1e-5, "{got} vs {want}");
        }
    }

    #[test]
    fn the_quality_cap_refits_with_practical_splits() {
        let scene = scene_with(Some(config(4, 60.0, Some([0.06, 0.15, 0.4]))));
        let medium = fit(&scene, &QualityParams::MEDIUM, false);
        assert_eq!(medium.count, 2);
        let n = 0.1_f32;
        let want = SUN_CASCADE_LAMBDA * n * powf(60.0 / n, 0.5)
            + (1.0 - SUN_CASCADE_LAMBDA) * (n + (60.0 - n) * 0.5);
        let got = fars(&medium);
        assert!((got[0] - want).abs() < 1e-4, "{} vs {want}", got[0]);
        assert_eq!(got[1], 60.0);
        assert_eq!(fit(&scene, &QualityParams::HIGH, false).count, 3);
    }

    #[test]
    fn one_cascade_spans_the_whole_range() {
        let scene = scene_with(Some(config(1, 100.0, None)));
        let fit = fit(&scene, &QualityParams::FULL, false);
        assert_eq!(fit.count, 1);
        assert!((fit.cascades[0].near - 0.1).abs() < 1e-5);
        assert_eq!(fit.cascades[0].far, 100.0);
    }

    #[test]
    fn shafts_extend_only_the_last_far() {
        let mut scene = scene_with(Some(config(4, 60.0, None)));
        let plain = fars(&fit(&scene, &QualityParams::FULL, true));
        assert_eq!(plain[3], 60.0, "no post, no extension");

        scene.post = Some(PostData {
            fog_density: 0.02,
            ..PostData::default()
        });
        let shafted = fars(&fit(&scene, &QualityParams::FULL, true));
        assert_eq!(shafted[..3], plain[..3]);
        assert!((shafted[3] - 150.0).abs() < 1e-3, "{}", shafted[3]);
        assert_eq!(fars(&fit(&scene, &QualityParams::FULL, false))[3], 60.0);

        scene.camera.projection =
            Mat4::perspective_rh(60.0_f32.to_radians(), aspect_ratio(EXTENT), 0.1, 120.0);
        let clamped = fars(&fit(&scene, &QualityParams::FULL, true));
        assert!((clamped[3] - 120.0).abs() < 0.12, "{}", clamped[3]);
    }

    #[test]
    fn the_distance_is_clipped_to_the_camera_far() {
        let scene = scene_with(Some(config(4, 2000.0, None)));
        let fit = fit(&scene, &QualityParams::FULL, false);
        let got = fars(&fit);
        assert!((got[3] - 1000.0).abs() < 1.0, "{}", got[3]);
        assert!(got.windows(2).all(|pair| pair[0] < pair[1]));
    }

    #[test]
    fn every_slice_corner_lands_inside_its_cascade() {
        let mut scene = scene_with(Some(config(4, 100.0, None)));
        move_camera(
            &mut scene,
            Mat4::look_at_rh(
                Vec3::new(7.3, 2.1, -4.9),
                Vec3::new(1.0, 0.0, -20.0),
                Vec3::Y,
            ),
        );
        let fit = fit(&scene, &QualityParams::FULL, false);
        let inverse = scene.camera.projection.inverse();
        let view_to_world = scene.camera.view.inverse();
        let ring = [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)];
        let near_ring = ring.map(|(x, y)| inverse.project_point3(Vec3::new(x, y, 0.0)));
        let far_ring = ring.map(|(x, y)| inverse.project_point3(Vec3::new(x, y, 1.0)));
        for cascade in &fit.cascades[..fit.count as usize] {
            let corners = slice_corners(
                &near_ring,
                &far_ring,
                0.1,
                1000.0,
                cascade.near,
                cascade.far,
            );
            for corner in corners {
                let ndc = cascade
                    .light_space
                    .project_point3(view_to_world.transform_point3(corner));
                let eps = 1e-3;
                assert!(
                    ndc.x.abs() <= 1.0 + eps && ndc.y.abs() <= 1.0 + eps,
                    "{ndc:?} outside cascade {cascade:?}"
                );
                assert!(ndc.z >= -eps && ndc.z <= 1.0 + eps, "{ndc:?}");
            }
        }
    }

    /// The fractional texel coordinate of a fixed world point under `cascade`.
    fn texel_phase(cascade: &SunCascade, point: Vec3, tile: u32) -> (f32, f32) {
        let ndc = cascade.light_space.project_point3(point);
        let coord = |v: f32| (v + 1.0) * 0.5 * tile as f32;
        (coord(ndc.x).fract(), coord(ndc.y).fract())
    }

    #[test]
    fn a_sub_texel_camera_move_does_not_slide_the_lattice() {
        let tile = QualityParams::FULL.shadow_map_size;
        let base_eye = Vec3::new(2.0, 1.0, 3.0);
        let make = |eye: Vec3| {
            let mut scene = scene_with(Some(config(4, 100.0, None)));
            move_camera(&mut scene, Mat4::look_at_rh(eye, eye - Vec3::Z, Vec3::Y));
            scene
        };
        let base = fit(&make(base_eye), &QualityParams::FULL, false);
        let direction = make(base_eye).sun.unwrap().direction;
        let lateral = direction.cross(Vec3::Y).normalize();
        let probe = Vec3::new(1.234, 0.5, -3.21);
        for axis in [Vec3::X, lateral] {
            let moved_scene = make(base_eye + axis * 0.3 * base.cascades[0].texel);
            let moved = fit(&moved_scene, &QualityParams::FULL, false);
            for i in 0..4 {
                assert_eq!(base.cascades[i].texel, moved.cascades[i].texel);
                let a = texel_phase(&base.cascades[i], probe, tile);
                let b = texel_phase(&moved.cascades[i], probe, tile);
                let wrap = |d: f32| (d - d.round()).abs();
                assert!(
                    wrap(a.0 - b.0) < 1e-3 && wrap(a.1 - b.1) < 1e-3,
                    "cascade {i}: {a:?} vs {b:?}"
                );
            }
        }
    }

    #[test]
    fn a_yaw_keeps_every_radius() {
        let eye = Vec3::new(0.0, 1.0, 0.0);
        let mut a = scene_with(Some(config(4, 100.0, None)));
        move_camera(&mut a, Mat4::look_at_rh(eye, eye - Vec3::Z, Vec3::Y));
        let mut b = a.clone();
        let yawed = Mat4::from_rotation_y(37.0_f32.to_radians());
        move_camera(
            &mut b,
            Mat4::look_to_rh(eye, yawed.transform_vector3(-Vec3::Z), Vec3::Y),
        );
        let (fa, fb) = (
            fit(&a, &QualityParams::FULL, false),
            fit(&b, &QualityParams::FULL, false),
        );
        for i in 0..4 {
            assert_eq!(fa.cascades[i].texel, fb.cascades[i].texel, "cascade {i}");
        }
    }

    #[test]
    fn an_orthographic_camera_fits() {
        let mut scene = scene_with(Some(config(4, 100.0, None)));
        scene.camera.projection = Mat4::orthographic_rh(
            -20.0 * aspect_ratio(EXTENT),
            20.0 * aspect_ratio(EXTENT),
            -20.0,
            20.0,
            0.1,
            1000.0,
        );
        let fit = fit(&scene, &QualityParams::FULL, false);
        let got = fars(&fit);
        assert!(got.windows(2).all(|pair| pair[0] < pair[1]), "{got:?}");
        for cascade in &fit.cascades[..4] {
            assert!(
                cascade
                    .light_space
                    .to_cols_array()
                    .iter()
                    .all(|v| v.is_finite())
            );
            assert!(cascade.texel > 0.0);
        }
    }

    #[test]
    fn the_fit_is_deterministic_and_clamps_a_rust_built_count() {
        let scene = scene_with(Some(config(9, 100.0, None)));
        let a = fit(&scene, &QualityParams::FULL, false);
        assert_eq!(a, fit(&scene, &QualityParams::FULL, false));
        assert_eq!(a.count, MAX_SUN_CASCADES);
    }

    fn cube(model: Mat4) -> crate::scene::MeshInstance {
        crate::scene::MeshInstance {
            porosity: crate::DEFAULT_POROSITY,
            coat: [0.0; 2],
            medium: 1.0,
            shape: crate::scene::MeshShape::Cube,
            model,
            normal_matrix: ludion_core::math::glam::Mat3::IDENTITY,
            color: [1.0; 4],
            material: [1.0, 0.0, 0.0],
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

    #[test]
    fn the_stats_mirror_the_fit_and_the_shared_caster_cull() {
        let mut scene = scene_with(Some(config(4, 100.0, None)));
        scene.meshes = [-2.0, -10.0, -30.0, -80.0]
            .map(|z| cube(Mat4::from_translation(Vec3::new(0.0, 0.0, z))))
            .to_vec()
            .into();
        let stats = sun_cascade_stats(&scene, &Quality::FULL, &QualityParams::FULL);
        let fit = fit(&scene, &QualityParams::FULL, false);
        assert_eq!((stats.authored, stats.count), (4, fit.count));
        assert_eq!(stats.tile, QualityParams::FULL.shadow_map_size);
        assert_eq!(stats.cascades.len(), 4);
        for (i, stat) in stats.cascades.iter().enumerate() {
            assert_eq!(
                (stat.near, stat.far),
                (fit.cascades[i].near, fit.cascades[i].far)
            );
            assert_eq!(stat.texel, fit.cascades[i].texel);
            if i > 0 {
                assert_eq!(stat.near, stats.cascades[i - 1].far);
                assert!(stat.far > stat.near);
            }
        }
        let bounds = instance_bounds(&scene.meshes.slice(..), &[], &[]);
        let want = sun_cascade_casters(&fit, &bounds);
        let got: Vec<u32> = stats.cascades.iter().map(|s| s.casters).collect();
        assert_eq!(got, want.iter().map(|k| k.len() as u32).collect::<Vec<_>>());
        assert!(got.iter().all(|&n| n >= 1), "{got:?}");
    }

    #[test]
    fn a_sun_side_caster_50m_away_stays_in_cascade_0() {
        let mut scene = scene_with(Some(SunCascadeConfig {
            shadow_near: 1.0,
            shadow_far: 200.0,
            ..config(4, 100.0, None)
        }));
        move_camera(
            &mut scene,
            Mat4::look_at_rh(
                Vec3::new(3.0, 2.0, 1.0),
                Vec3::new(0.0, 0.0, -20.0),
                Vec3::Y,
            ),
        );
        let fit = fit(&scene, &QualityParams::FULL, false);
        let camera = cascade_camera(&scene.camera).expect("a camera");
        let view_to_world = scene.camera.view.inverse();
        let direction = scene.sun.as_ref().unwrap().direction;
        let cascade = &fit.cascades[0];
        let corners = slice_corners(
            &camera.near_corners,
            &camera.far_corners,
            camera.near,
            camera.far,
            cascade.near,
            cascade.far,
        );
        for corner in corners {
            let caster = view_to_world.transform_point3(corner) - direction * 50.0;
            let ndc = cascade.light_space.project_point3(caster);
            assert!((0.0..=1.0).contains(&ndc.z), "{ndc:?}");
        }
    }

    #[test]
    fn a_symmetric_range_keeps_its_box() {
        let scene = scene_with(Some(config(4, 100.0, None)));
        let tile = QualityParams::FULL.shadow_map_size;
        let fit = fit(&scene, &QualityParams::FULL, false);
        for cascade in &fit.cascades[..4] {
            let radius = cascade.texel * (tile - 2) as f32 * 0.5;
            let want = 2.0 * 60.0_f32.max(radius);
            assert!(
                (cascade.depth_range - want).abs() <= want * 1e-5,
                "{} vs {want}",
                cascade.depth_range
            );
        }
    }

    #[test]
    fn the_chain_and_the_fit_agree_on_every_trigger() {
        let normal = scene_with(Some(config(4, 100.0, None)));
        let sliver = scene_with(Some(config(4, 0.05, None)));
        let mut ortho = normal.clone();
        ortho.camera.projection = Mat4::orthographic_rh(-10.0, 10.0, -10.0, 10.0, 0.0, 100.0);
        let mut nan = normal.clone();
        nan.camera.projection = Mat4::from_cols_array(&[f32::NAN; 16]);
        let tiny_map = QualityParams {
            shadow_map_size: 3,
            ..QualityParams::FULL
        };
        let rows = [
            ("a sliver distance", &sliver, QualityParams::FULL, Some(4)),
            ("a 3-texel map", &normal, tiny_map, None),
            ("an ortho near of 0", &ortho, QualityParams::FULL, None),
            ("a NaN projection", &nan, QualityParams::FULL, None),
            ("the normal scene", &normal, QualityParams::FULL, Some(4)),
        ];
        for (name, scene, params, want) in rows {
            let chain = PostChain::for_scene(scene).masked(&Quality::FULL, &params);
            let fit = fit_sun_cascades(scene, &params, chain.shafts);
            assert_eq!(chain.sun_cascades, want, "{name}: chain");
            assert_eq!(fit.map(|f| f.count), want, "{name}: fit");
        }
        let fit = fit(&sliver, &QualityParams::FULL, false);
        let bounds: Vec<f32> = std::iter::once(fit.cascades[0].near)
            .chain(fars(&fit))
            .collect();
        assert!(bounds.iter().all(|b| b.is_finite()), "{bounds:?}");
        assert!(
            bounds.windows(2).all(|pair| pair[0] < pair[1]),
            "{bounds:?}"
        );
    }

    #[test]
    fn the_caster_margin_mirrors_the_shader_penumbra_cap() {
        let wgsl = include_str!("shaders/snippets/shadow_bindings.wgsl");
        assert!(
            wgsl.contains("const MAX_PENUMBRA_TEXELS: f32 = 16.0;"),
            "shadow_bindings.wgsl's MAX_PENUMBRA_TEXELS moved: update MAX_PENUMBRA_TEXELS here"
        );
        assert_eq!(MAX_PENUMBRA_TEXELS, 16.0);
    }

    /// A scene whose camera looks along a diagonal past a low sun, so every caster box narrows.
    fn receiver_scene() -> RenderScene {
        let mut scene = scene_with(Some(config(4, 100.0, None)));
        move_camera(
            &mut scene,
            Mat4::look_at_rh(
                Vec3::new(7.3, 2.1, -4.9),
                Vec3::new(1.0, 0.0, -20.0),
                Vec3::Y,
            ),
        );
        scene
    }

    #[test]
    fn the_caster_box_lies_inside_the_drawn_box_and_narrows_it() {
        let scene = receiver_scene();
        let fit = fit(&scene, &QualityParams::FULL, false);
        for (i, cascade) in fit.cascades[..4].iter().enumerate() {
            assert_ne!(cascade.caster_space, cascade.light_space, "cascade {i}");
            let to_world = cascade.caster_space.inverse();
            for corner in [-1.0, 1.0]
                .into_iter()
                .flat_map(|x| [-1.0, 1.0].map(|y| (x, y)))
                .flat_map(|(x, y)| [0.0, 1.0].map(|z| Vec3::new(x, y, z)))
            {
                let drawn = cascade
                    .light_space
                    .project_point3(to_world.project_point3(corner));
                let eps = 1e-4;
                assert!(
                    drawn.x.abs() <= 1.0 + eps && drawn.y.abs() <= 1.0 + eps,
                    "cascade {i}: {drawn:?}"
                );
                assert!((drawn.z - corner.z).abs() <= eps, "cascade {i}: {drawn:?}");
            }
        }
    }

    #[test]
    fn the_caster_box_holds_every_receiver_and_the_previous_band_with_margin() {
        let scene = receiver_scene();
        let fit = fit(&scene, &QualityParams::FULL, false);
        let camera = cascade_camera(&scene.camera).expect("a camera");
        let view_to_world = scene.camera.view.inverse();
        let direction = scene.sun.as_ref().unwrap().direction;
        let light_to_world = Mat4::look_to_rh(Vec3::ZERO, direction, Vec3::Y).inverse();
        let (light_x, light_y) = (
            light_to_world.x_axis.truncate(),
            light_to_world.y_axis.truncate(),
        );
        let inside = |space: Mat4, world: Vec3| {
            let p = space.project_point3(world);
            p.x.abs() <= 1.0 + 1e-4 && p.y.abs() <= 1.0 + 1e-4
        };
        for i in 0..4 {
            let cascade = &fit.cascades[i];
            let start = if i == 0 {
                cascade.near
            } else {
                let previous = &fit.cascades[i - 1];
                previous.far - 0.1 * (previous.far - previous.near)
            };
            // Shy of the margin by a hair, for the round trip through the matrices.
            let reach = 0.999 * SUN_CASCADE_CASTER_MARGIN_TEXELS * cascade.texel;
            let corners = slice_corners(
                &camera.near_corners,
                &camera.far_corners,
                camera.near,
                camera.far,
                start,
                cascade.far,
            );
            for corner in corners {
                let world = view_to_world.transform_point3(corner);
                assert!(inside(cascade.caster_space, world), "cascade {i}: {corner}");
                // Every filter tap's reach is kept, wherever the drawn box still has texels.
                for offset in [light_x, -light_x, light_y, -light_y] {
                    let tap = world + offset * reach;
                    assert!(
                        inside(cascade.caster_space, tap) || !inside(cascade.light_space, tap),
                        "cascade {i}: a tap off {corner} is dropped"
                    );
                }
            }
        }
    }

    #[test]
    fn the_debug_view_and_a_viewmodel_keep_the_full_box() {
        let mut scene = receiver_scene();
        scene.debug_view = Some(crate::DebugView::SunCascades);
        let viewed = fit(&scene, &QualityParams::FULL, false);
        for cascade in &viewed.cascades[..4] {
            assert_eq!(cascade.caster_space, cascade.light_space);
        }

        let mut scene = receiver_scene();
        let mut gun = cube(Mat4::IDENTITY);
        gun.viewmodel = true;
        scene.meshes.push(gun);
        let armed = fit(&scene, &QualityParams::FULL, false);
        assert_eq!(
            armed.cascades[0].caster_space,
            armed.cascades[0].light_space
        );
        for cascade in &armed.cascades[1..4] {
            assert_ne!(cascade.caster_space, cascade.light_space);
        }
    }

    #[test]
    fn the_stats_are_empty_without_a_fit() {
        let scene = scene_with(Some(config(4, 100.0, None)));
        let low = sun_cascade_stats(&scene, &Quality::LOW, &QualityParams::LOW);
        assert_eq!(
            low,
            SunCascadeStats {
                authored: 4,
                ..SunCascadeStats::default()
            }
        );
        let plain = sun_cascade_stats(&scene_with(None), &Quality::FULL, &QualityParams::FULL);
        assert_eq!(plain, SunCascadeStats::default());
    }

    fn inside_xy(space: Mat4, world: Vec3) -> bool {
        let p = space.project_point3(world);
        p.x.abs() <= 1.0 + 1e-4 && p.y.abs() <= 1.0 + 1e-4
    }

    /// `world` and every filter tap off it stay in `cascade`'s caster box, wherever the drawn box
    /// still has texels.
    fn keeps_every_tap(scene: &RenderScene, cascade: &SunCascade, world: Vec3) -> bool {
        let direction = scene.sun.as_ref().unwrap().direction;
        let light_to_world = Mat4::look_to_rh(Vec3::ZERO, direction, Vec3::Y).inverse();
        let (x, y) = (
            light_to_world.x_axis.truncate(),
            light_to_world.y_axis.truncate(),
        );
        // Shy of the margin by a hair, for the round trip through the matrices.
        let reach = 0.999 * SUN_CASCADE_CASTER_MARGIN_TEXELS * cascade.texel;
        inside_xy(cascade.caster_space, world)
            && [x, -x, y, -y].into_iter().all(|offset| {
                let tap = world + offset * reach;
                inside_xy(cascade.caster_space, tap) || !inside_xy(cascade.light_space, tap)
            })
    }

    fn view_depth(scene: &RenderScene, world: Vec3) -> f32 {
        -scene.camera.view.transform_point3(world).z
    }

    /// The cascade a lookup at view depth `depth` reads, and the next one when `depth` is in the last
    /// tenth of its slice; empty past the last far.
    fn read_cascades(fit: &SunCascades, depth: f32) -> Vec<usize> {
        let cascades = &fit.cascades[..fit.count as usize];
        let Some(k) = cascades.iter().position(|c| depth < c.far) else {
            return Vec::new();
        };
        let c = &cascades[k];
        if k + 1 < cascades.len() && depth >= c.far - 0.1 * (c.far - c.near) {
            vec![k, k + 1]
        } else {
            vec![k]
        }
    }

    fn shadowed_particle(center: Vec3, radius: f32) -> crate::scene::ParticleInstance {
        crate::scene::ParticleInstance {
            center,
            right: Vec3::X,
            up: Vec3::Y,
            size: 2.0 * radius,
            color: [1.0; 4],
            softness: 0.0,
            additive: false,
            lit: true,
            shadowed: true,
            streak: Vec3::ZERO,
            viewmodel: false,
            medium: 1.0,
            texture: None,
            uv: crate::scene::ParticleInstance::FULL_UV,
            soft: 0.0,
            light_wrap: 0.0,
        }
    }

    /// The view-space ring at view depth `depth`: its centre, and its four corners and four edge
    /// midpoints.
    fn ring(camera: &CascadeCamera, depth: f32) -> (Vec3, [Vec3; 8]) {
        let corners = slice_corners(
            &camera.near_corners,
            &camera.far_corners,
            camera.near,
            camera.far,
            depth,
            depth,
        );
        let middle = corners[..4].iter().copied().sum::<Vec3>() / 4.0;
        let points = std::array::from_fn(|i| {
            if i < 4 {
                corners[i]
            } else {
                0.5 * (corners[i - 4] + corners[(i - 3) % 4])
            }
        });
        (middle, points)
    }

    /// A disc of radius r whose centre sits 0.9 r past the frustum's side, at view depths across
    /// slice 2: part of it is on screen, and its one shadow tap is at the centre.
    #[test]
    fn a_shadowed_particle_past_the_frustum_side_keeps_its_casters() {
        let base = receiver_scene();
        let bare = fit(&base, &QualityParams::FULL, false);
        let fragment_only =
            fragment_only_caster_spaces(&base, &bare, QualityParams::FULL.shadow_map_size);
        let camera = cascade_camera(&base.camera).expect("a camera");
        let view_to_world = base.camera.view.inverse();
        let slice = &bare.cascades[2];
        let radius = 3.0;
        let mut dropped = 0;
        for t in [0.0, 0.25, 0.5, 0.75, 0.97] {
            let (middle, points) = ring(&camera, slice.near + t * (slice.far - slice.near));
            for point in points {
                let outward = (point - middle).normalize();
                let centre = view_to_world.transform_point3(point + outward * 0.9 * radius);
                let mut scene = base.clone();
                scene.particles.push(shadowed_particle(centre, radius));
                let padded = fit(&scene, &QualityParams::FULL, false);
                let read = read_cascades(&padded, view_depth(&scene, centre));
                assert!(read.contains(&2), "t {t}: {read:?}");
                for k in read {
                    assert!(
                        keeps_every_tap(&scene, &padded.cascades[k], centre),
                        "t {t}: the tap at {centre} loses a caster in cascade {k}"
                    );
                    dropped += usize::from(!inside_xy(fragment_only[k], centre));
                }
            }
        }
        assert!(
            dropped > 0,
            "the fragment-only box already holds every centre"
        );
    }

    /// A lift toward the sun keeps the light-space column, so its hole is the slice it lands in: an
    /// on-screen point outside slice k's band, lifted into slice k + 1.
    #[test]
    fn a_wrap_lift_into_the_next_slice_keeps_its_casters() {
        let base = receiver_scene();
        let bare = fit(&base, &QualityParams::FULL, false);
        let fragment_only =
            fragment_only_caster_spaces(&base, &bare, QualityParams::FULL.shadow_map_size);
        let camera = cascade_camera(&base.camera).expect("a camera");
        let view_to_world = base.camera.view.inverse();
        // A wrap cube of half-extent 2 lifts by at most 2·(2 + 2 + 2) metres.
        let mut scene = base.clone();
        let mut wrapped = cube(Mat4::from_scale(Vec3::splat(4.0)));
        wrapped.wrap = 0.5;
        scene.meshes.push(wrapped);
        assert_eq!(shadow_lookup_pad(&scene), 12.0);
        let padded = fit(&scene, &QualityParams::FULL, false);
        let l_sun = -scene.sun.as_ref().unwrap().direction;
        let lift = 0.95 * 12.0;
        let (mut crossed, mut dropped) = (0, 0);
        for slice in &bare.cascades[..3] {
            for t in [0.2, 0.5, 0.7, 0.85] {
                let depth = slice.near + t * (slice.far - slice.near);
                let (middle, points) = ring(&camera, depth);
                for point in points {
                    let on_screen =
                        view_to_world.transform_point3(middle + (point - middle) * 0.98);
                    let lifted = on_screen + l_sun * lift;
                    let lifted_depth = view_depth(&scene, lifted);
                    crossed += usize::from(lifted_depth > slice.far);
                    for k in read_cascades(&padded, lifted_depth) {
                        assert!(
                            keeps_every_tap(&scene, &padded.cascades[k], lifted),
                            "a lift from {on_screen} loses a caster in cascade {k}"
                        );
                        dropped += usize::from(!inside_xy(fragment_only[k], lifted));
                    }
                }
            }
        }
        assert!(crossed > 0, "no lift crosses into the next slice");
        assert!(
            dropped > 0,
            "the fragment-only box already holds every lifted point"
        );
    }

    #[test]
    fn the_eye_is_in_cascade_0s_caster_box() {
        let mut scene = receiver_scene();
        scene.post = Some(PostData {
            fog_density: 0.02,
            ..PostData::default()
        });
        for shafts in [false, true] {
            let fit = fit(&scene, &QualityParams::FULL, shafts);
            assert!(
                keeps_every_tap(&scene, &fit.cascades[0], scene.camera.position),
                "shafts {shafts}"
            );
        }
    }

    fn rain(shadowed: bool) -> crate::rain::RainData {
        crate::rain::RainData {
            radius: 16.0,
            height: [-6.0, 14.0],
            cell: 4.0,
            fall_speed: [7.0, 9.0],
            wind: [1.2, 0.0, 0.4],
            gust: 0.15,
            drop_width: 0.006,
            streak: 1.0,
            color: [0.55, 0.6, 0.65, 0.25],
            lit: true,
            medium: 1.0,
            occlusion: true,
            wetness: 0.0,
            ripples: 0.0,
            splash_rate: 0.0,
            shadowed,
            backlight: 0.0,
            seed: 0,
            time_s: 3.25,
            per_tile: 96,
        }
    }

    #[test]
    fn a_shadowed_rain_keeps_every_full_box() {
        let mut scene = receiver_scene();
        scene.rain = Some(rain(true));
        let shadowed = fit(&scene, &QualityParams::FULL, false);
        for cascade in &shadowed.cascades[..4] {
            assert_eq!(cascade.caster_space, cascade.light_space);
        }
        scene.rain = Some(rain(false));
        let plain = fit(&scene, &QualityParams::FULL, false);
        for cascade in &plain.cascades[..4] {
            assert_ne!(cascade.caster_space, cascade.light_space);
        }
    }

    /// A shadowed rain keeps the full box because its drops have no cheap bound: a drop whose base is a
    /// streak length outside the frustum's side has its streak on screen, and its tap there is dropped
    /// by the fragment-only box but kept by the fallback. The procedural drops are too sparse for a
    /// deterministic GPU negative (about a thousand fixtures tried), so this is the proof that rain
    /// needs the fallback rather than a pad.
    #[test]
    fn a_rain_drops_base_outside_the_side_needs_the_full_box() {
        let streak = 3.0;
        let mut scene = receiver_scene();
        scene.rain = Some(rain(true));
        let fallback = fit(&scene, &QualityParams::FULL, false);
        scene.rain = None;
        let bare = fit(&scene, &QualityParams::FULL, false);
        let fragment_only =
            fragment_only_caster_spaces(&scene, &bare, QualityParams::FULL.shadow_map_size);
        let view_to_world = scene.camera.view.inverse();
        let k = 2;
        let slice = bare.cascades[k];
        let depth = slice.near + 0.95 * (slice.far - slice.near);
        // The frustum's half-width at this depth, from the projection.
        let half_width = depth / scene.camera.projection.x_axis.x;
        for side in [-1.0, 1.0] {
            let base = view_to_world.transform_point3(Vec3::new(
                side * (half_width + streak),
                0.0,
                -depth,
            ));
            assert!(
                (view_depth(&scene, base) - depth).abs() < 1e-3,
                "the base sits at depth {depth}, inside slice {k}"
            );
            assert!(
                keeps_every_tap(&scene, &fallback.cascades[k], base),
                "side {side}: the fallback box loses the drop"
            );
            let mut bare_k = bare.cascades[k];
            bare_k.caster_space = fragment_only[k];
            assert!(
                !keeps_every_tap(&scene, &bare_k, base),
                "side {side}: the fragment-only box already keeps the drop's tap"
            );
        }
    }

    /// Without a pad the region is the fragments' own, except that slice 0 reaches the eye.
    #[test]
    fn no_pad_keeps_the_fragment_boxes_and_slice_0_adds_the_eye() {
        let scene = receiver_scene();
        assert_eq!(shadow_lookup_pad(&scene), 0.0);
        let fit = fit(&scene, &QualityParams::FULL, false);
        let fragment_only =
            fragment_only_caster_spaces(&scene, &fit, QualityParams::FULL.shadow_map_size);
        for (i, space) in fragment_only.iter().enumerate().skip(1) {
            assert_eq!(fit.cascades[i].caster_space, *space, "cascade {i}");
        }
        let to_world = fragment_only[0].inverse();
        for corner in [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)] {
            let world = to_world.project_point3(Vec3::new(corner.0, corner.1, 0.5));
            assert!(inside_xy(fit.cascades[0].caster_space, world), "{corner:?}");
        }
    }

    #[test]
    fn a_viewmodel_particle_or_mesh_adds_no_pad() {
        let mut scene = receiver_scene();
        let mut particle = shadowed_particle(Vec3::ZERO, 5.0);
        particle.viewmodel = true;
        scene.particles.push(particle);
        let mut gun = cube(Mat4::from_scale(Vec3::splat(4.0)));
        gun.viewmodel = true;
        gun.wrap = 1.0;
        scene.meshes.push(gun);
        let mut unlit = shadowed_particle(Vec3::ZERO, 5.0);
        unlit.lit = false;
        scene.particles.push(unlit);
        assert_eq!(shadow_lookup_pad(&scene), 0.0);
        scene
            .particles
            .push(shadowed_particle(Vec3::ZERO, f32::NAN));
        assert_eq!(shadow_lookup_pad(&scene), f32::INFINITY);
    }

    #[test]
    fn the_particle_pad_mirrors_the_shader_quad() {
        let wgsl = include_str!("shaders/snippets/quad.wgsl");
        assert!(
            wgsl.contains("const QUAD_PAD: f32 = 1.05;"),
            "quad.wgsl's QUAD_PAD moved: update QUAD_PAD here"
        );
    }

    /// `SUN_CASCADE_CASTER_MARGIN_TEXELS` budgets a PCF reach of up to 5×5 taps.
    #[test]
    fn every_presets_pcf_fits_the_caster_margin() {
        for (label, params) in [
            ("low", QualityParams::LOW),
            ("medium", QualityParams::MEDIUM),
            ("high", QualityParams::HIGH),
            ("full", QualityParams::FULL),
        ] {
            assert!(
                params.pcf <= 5,
                "`{label}` runs a {0}x{0} PCF kernel: widen SUN_CASCADE_CASTER_MARGIN_TEXELS",
                params.pcf
            );
        }
    }
}
