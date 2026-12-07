// Rain's wetness, shared by the surfaces it falls on (mesh, terrain). `wet_map` is declared here,
// not in `mesh_shading.wgsl`, because the lit decal pass shares that snippet and already fills the
// fragment stage's sampled-texture limit.

// The overhead rain-occlusion map, read with `textureLoad` by `surface_wetness`. A frame without
// rain (and the blended mesh draws) binds a 1×1 fallback and carries `wet = 0`, so it is never
// read.
@group(3) @binding(11) var wet_map: texture_depth_2d;

// How wet the rain has left a surface point, in [0, 1]: `wetness × exposure × facing`. Exposure is
// the overhead occlusion map's — a point at its column's top is 1, one under a roof 0 — and blends
// over the map's outer 10 % to the sky visibility (the open sky without a `GiVolume`). Facing is 1
// looking up, 0.5 on a wall, 0 looking down. 0 without rain; `n` is the geometric normal.
fn surface_wetness(world_pos: vec3<f32>, n: vec3<f32>) -> f32 {
    if (env.wet.x <= 0.0) {
        return 0.0;
    }
    var beyond = 1.0;
    if (env.gi_origin.w > 0.5) {
        beyond = mix(1.0, gi_sky_visibility(world_pos, n), env.params.w);
    }
    var exposure = beyond;
    if (env.wet.y > 0.5) {
        let column = occluder_top(env.wet_view, wet_map, world_pos);
        if (column.y > 0.5) {
            var under = 1.0;
            if (column.x > NO_OCCLUDER) {
                under = smoothstep(column.x - 0.2, column.x, world_pos.y);
            }
            let clip = env.wet_view * vec4<f32>(world_pos, 1.0);
            let edge = max(abs(clip.x), abs(clip.y)) * env.wet.z;
            exposure = mix(beyond, under, 1.0 - smoothstep(0.9 * env.wet.z, env.wet.z, edge));
        }
    }
    let facing = clamp(0.5 + 0.5 * n.y, 0.0, 1.0);
    return env.wet.x * exposure * facing;
}

// The `rain_occlusion` debug view's tints (`env.wet.w` = 1): blue where rain reaches a surface,
// orange where it is covered. Mirrors `debug_view.rs::RAIN_VIEW_EXPOSED` / `RAIN_VIEW_COVERED`.
const RAIN_VIEW_EXPOSED = vec3<f32>(0.15, 0.55, 1.0);
const RAIN_VIEW_COVERED = vec3<f32>(1.0, 0.45, 0.1);

// The view's tint for a fragment: untinted outside the map; inside, its column's exposure (the
// `under` term of `surface_wetness`, 1 where no occluder is above) picks between the two.
fn rain_view_tint(world_pos: vec3<f32>) -> vec3<f32> {
    let column = occluder_top(env.wet_view, wet_map, world_pos);
    if (column.y < 0.5) {
        return vec3<f32>(1.0);
    }
    var under = 1.0;
    if (column.x > NO_OCCLUDER) {
        under = smoothstep(column.x - 0.2, column.x, world_pos.y);
    }
    return mix(RAIN_VIEW_COVERED, RAIN_VIEW_EXPOSED, under);
}

// The wet look (`Plan/rain-and-wet.md` decision 14): the albedo multiplier at full wetness and
// porosity, and the roughness of a water film.
const WET_ALBEDO_DARKEN: f32 = 0.6;
const WET_ROUGHNESS: f32 = 0.08;

fn wet_albedo(albedo: vec3<f32>, wet: f32, porosity: f32) -> vec3<f32> {
    return albedo * mix(1.0, WET_ALBEDO_DARKEN, wet * porosity);
}

// Metal keeps its roughness.
fn wet_roughness(roughness: f32, metallic: f32, wet: f32) -> f32 {
    return mix(roughness, WET_ROUGHNESS, wet * (1.0 - metallic));
}
