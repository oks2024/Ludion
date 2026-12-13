// The ground in the scene pass: CDLOD patches (`snippets/terrain.wgsl`) with blended layers,
// wetted by rain as the mesh is (`snippets/wet.wgsl`) and lit by the mesh shading into the scene
// pass's three targets, plus a probe capture's emissive one. There is no per-vertex buffer.

struct TerrainVsOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) world_pos: vec3<f32>,
    @location(1) q: vec2<f32>,
    // How far the shadow lookup lifts the position.
    @location(2) rise: f32,
};

@vertex
fn vs_main(
    @location(0) patch_cell: vec4<u32>,
    @location(1) patch_morph: vec4<f32>,
    @location(2) patch_drop: vec4<f32>,
    @location(3) patch_rise: vec4<f32>,
    @location(4) patch_rise_coarse: vec4<f32>,
    @builtin(vertex_index) vi: u32,
) -> TerrainVsOut {
    let v = terrain_vertex(patch_cell, patch_morph, patch_drop, vi, camera.cam_pos.xz);
    let rise = terrain_rise(patch_rise, patch_rise_coarse, v.t, v.k);
    return TerrainVsOut(camera.view_proj * vec4<f32>(v.world, 1.0), v.world, v.q, rise);
}

struct TerrainFarVsOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) world_pos: vec3<f32>,
    @location(1) q: vec2<f32>,
    @location(2) normal: vec3<f32>,
    @location(3) weights_a: vec4<f32>,
    @location(4) weights_b: vec4<f32>,
    @location(5) rise: f32,
};

@vertex
fn vs_far(
    @location(0) patch_cell: vec4<u32>,
    @location(1) patch_morph: vec4<f32>,
    @location(3) patch_rise: vec4<f32>,
    @location(4) patch_rise_coarse: vec4<f32>,
    @builtin(vertex_index) vi: u32,
) -> TerrainFarVsOut {
    let v = terrain_far_vertex(patch_cell, patch_morph, vi, camera.cam_pos.xz);
    let rise = terrain_rise(patch_rise, patch_rise_coarse, v.t, v.k);
    return TerrainFarVsOut(camera.view_proj * vec4<f32>(v.world, 1.0), v.world, v.q, v.normal, v.weights_a, v.weights_b, rise);
}

struct TerrainOut {
    @location(0) color: vec4<f32>,
    @location(1) normal_roughness: vec4<f32>,
    @location(2) specular: vec4<f32>,
}

struct TerrainSurface {
    albedo: vec3<f32>,
    roughness: f32,
    metallic: f32,
    porosity: f32,
    occlusion: f32,
    normal: vec3<f32>,
}

// The smallest share of a triplanar plane that is still sampled.
const TERRAIN_TRIPLANAR_CUTOFF: f32 = 0.02;

// The share of the x, y and z planes under a triplanar layer; exactly (0, 1, 0) on flat ground.
fn terrain_plane_weights(n: vec3<f32>) -> vec3<f32> {
    let squared = n * n;
    var w = squared * squared;
    w /= w.x + w.y + w.z;
    w = select(w, vec3<f32>(0.0), w < vec3<f32>(TERRAIN_TRIPLANAR_CUTOFF));
    return w / (w.x + w.y + w.z);
}

// A layer's maps on one plane, or summed over three: the albedo, the roughness multiplier, the
// occlusion and the world normal.
struct TerrainTexel {
    albedo: vec3<f32>,
    roughness: f32,
    occlusion: f32,
    normal: vec3<f32>,
}

// The maps of layer `slot` on the plane whose tangent coordinate is `p`, with the world position's
// screen gradients on that plane; `n` is the geometric normal as (tangent u, tangent v, plane axis),
// and so is the returned normal (the whiteout blend). A map the layer lacks reads as neutral. `offset`
// is `TerrainLayerParams.tiling.yzw` on the same plane: the maps are the world's, not the scene's.
fn terrain_plane(
    slot: u32,
    offset: vec2<f32>,
    p: vec2<f32>,
    dx: vec2<f32>,
    dy: vec2<f32>,
    n: vec3<f32>,
) -> TerrainTexel {
    let layer = terrain.layers[slot];
    let tiling = layer.tiling.x;
    let uv = p * tiling + offset;
    var texel = TerrainTexel(vec3<f32>(1.0), 1.0, 1.0, n);
    if ((layer.flags.x & TERRAIN_ALBEDO_MAP) != 0u) {
        texel.albedo = textureSampleGrad(terrain_albedo, terrain_layer_sampler, uv, slot, dx * tiling, dy * tiling).rgb;
    }
    if ((layer.flags.x & TERRAIN_SURFACE_MAP) != 0u) {
        let s = textureSampleGrad(terrain_surface, terrain_layer_sampler, uv, slot, dx * tiling, dy * tiling);
        let m = (s.xy * 2.0 - 1.0) * layer.metallic_porosity.z;
        // glTF's bitangent points to the image's top, so a positive green leans toward -v.
        let t = vec2<f32>(m.x, -m.y);
        let tz = sqrt(max(0.0, 1.0 - dot(t, t)));
        texel.roughness = s.b;
        texel.occlusion = s.a;
        texel.normal = vec3<f32>(t + n.xy, tz * n.z);
    }
    return texel;
}

fn terrain_accumulate(sum: ptr<function, TerrainTexel>, texel: TerrainTexel, normal: vec3<f32>, w: f32) {
    (*sum).albedo += texel.albedo * w;
    (*sum).roughness += texel.roughness * w;
    (*sum).occlusion += texel.occlusion * w;
    (*sum).normal += normal * w;
}

// World to a side plane's (u, v, axis) frame and back: each swizzle is its own inverse. v runs down
// the world's y, so an image's top is at the top of a cliff. The +x and -z faces see it mirrored.
fn terrain_plane_x(v: vec3<f32>) -> vec3<f32> {
    return vec3<f32>(v.z, -v.y, v.x);
}

fn terrain_plane_z(v: vec3<f32>) -> vec3<f32> {
    return vec3<f32>(v.x, -v.y, v.z);
}

// The maps of layer `slot` at the world position `p`, whose screen gradients are `dx` and `dy`:
// projected from above, or from the three planes by `planes`. The normal is not yet unit length.
fn terrain_layer_texel(
    slot: u32,
    p: vec3<f32>,
    dx: vec3<f32>,
    dy: vec3<f32>,
    n: vec3<f32>,
    planes: vec3<f32>,
) -> TerrainTexel {
    var w = vec3<f32>(0.0, 1.0, 0.0);
    if ((terrain.layers[slot].flags.x & TERRAIN_TRIPLANAR) != 0u) {
        w = planes;
    }
    var sum = TerrainTexel(vec3<f32>(0.0), 0.0, 0.0, vec3<f32>(0.0));
    let offset = terrain.layers[slot].tiling.yzw;
    if (w.x > 0.0) {
        let texel = terrain_plane(slot, terrain_plane_x(offset).xy, terrain_plane_x(p).xy, terrain_plane_x(dx).xy, terrain_plane_x(dy).xy, terrain_plane_x(n));
        terrain_accumulate(&sum, texel, terrain_plane_x(texel.normal), w.x);
    }
    if (w.y > 0.0) {
        let texel = terrain_plane(slot, offset.xz, p.xz, dx.xz, dy.xz, n.xzy);
        terrain_accumulate(&sum, texel, texel.normal.xzy, w.y);
    }
    if (w.z > 0.0) {
        let texel = terrain_plane(slot, terrain_plane_z(offset).xy, terrain_plane_z(p).xy, terrain_plane_z(dx).xy, terrain_plane_z(dy).xy, terrain_plane_z(n));
        terrain_accumulate(&sum, texel, terrain_plane_z(texel.normal), w.z);
    }
    return sum;
}

// What the ground's point data says at a fragment: the geometric normal and the layer weights.
struct TerrainPoint {
    normal: vec3<f32>,
    weights_a: vec4<f32>,
    weights_b: vec4<f32>,
}

fn terrain_point_at(q: vec2<f32>) -> TerrainPoint {
    let uv = terrain_uv(q);
    return TerrainPoint(
        terrain_normal_at(q),
        textureSampleLevel(terrain_weights_a, terrain_sampler, uv, 0.0),
        textureSampleLevel(terrain_weights_b, terrain_sampler, uv, 0.0),
    );
}

// The layers blended by their weights. Filtered weights still sum to 1, so the blend is convex. A
// layer without maps keeps its flat values and the geometric normal.
fn terrain_surface_at(
    a: vec4<f32>,
    b: vec4<f32>,
    world_pos: vec3<f32>,
    dx: vec3<f32>,
    dy: vec3<f32>,
    geometric: vec3<f32>,
) -> TerrainSurface {
    var weights = array<f32, 8>(a.x, a.y, a.z, a.w, b.x, b.y, b.z, b.w);
    let sum = dot(a, vec4<f32>(1.0)) + dot(b, vec4<f32>(1.0));
    let s = max(sum, 1e-4);
    let planes = terrain_plane_weights(geometric);
    var surface = TerrainSurface(vec3<f32>(0.0), 0.0, 0.0, 0.0, 1.0, geometric);
    var normal = vec3<f32>(0.0);
    var bumped = false;
    // Summed as what is taken away, so ground without occlusion maps gets exactly 1.
    var occluded = 0.0;
    for (var i = 0u; i < terrain.layer_count; i++) {
        let w = weights[i] / s;
        if (w <= 0.0) {
            continue;
        }
        let layer = terrain.layers[i];
        var albedo = layer.base_roughness.rgb;
        var roughness = layer.base_roughness.a;
        var layer_normal = geometric;
        let flags = layer.flags.x;
        if ((flags & (TERRAIN_ALBEDO_MAP | TERRAIN_SURFACE_MAP)) != 0u) {
            let texel = terrain_layer_texel(i, world_pos, dx, dy, geometric, planes);
            if ((flags & TERRAIN_ALBEDO_MAP) != 0u) {
                albedo *= texel.albedo;
            }
            if ((flags & TERRAIN_SURFACE_MAP) != 0u) {
                roughness *= texel.roughness;
                occluded += layer.metallic_porosity.w * (1.0 - texel.occlusion) * w;
                layer_normal = normalize(texel.normal);
                bumped = true;
            }
        }
        surface.albedo += albedo * w;
        surface.roughness += roughness * w;
        surface.metallic += layer.metallic_porosity.x * w;
        surface.porosity += layer.metallic_porosity.y * w;
        normal += layer_normal * w;
    }
    surface.occlusion = 1.0 - occluded;
    if (bumped) {
        surface.normal = normalize(normal);
    }
    return surface;
}

// Only the sun-shadow lookup is lifted by `rise` over the drawn chord; the drawn position stays for
// everything else.
fn terrain_shade(clip: vec4<f32>, world_pos: vec3<f32>, rise: f32, point: TerrainPoint) -> TerrainOut {
    // Taken in uniform control flow: the layer loop samples by explicit gradients.
    let dx = dpdx(world_pos);
    let dy = dpdy(world_pos);
    var ao = 1.0;
    if (env.ao.x > 0.5) {
        ao = textureSampleLevel(ao_tex, env_samp, clip.xy * env.ao.yz, 0.0).r;
    }
    let geometric = point.normal;
    let surface = terrain_surface_at(point.weights_a, point.weights_b, world_pos, dx, dy, geometric);
    let wet = surface_wetness(world_pos, geometric);
    let albedo = wet_albedo(surface.albedo, wet, surface.porosity);
    let roughness = wet_roughness(surface.roughness, surface.metallic, wet);
    var normal = surface.normal;
    if (env.ripple.z > 0.0 && wet > 0.0) {
        normal = ripple_normal(normal, geometric, world_pos, env.ripple.x, bitcast<u32>(env.ripple.y), env.ripple_lattice, env.ripple.z * wet);
    }
    sun_shadow_lift = rise;
    let shaded = shade(
        world_pos,
        normal,
        albedo,
        vec3<f32>(roughness, surface.metallic, 0.0),
        ao,
        clip.xy,
        surface.occlusion,
    );
    var lit = shaded.lit;
    if (env.wet.w > 0.5) {
        lit = lit * rain_view_tint(world_pos);
    }
    return TerrainOut(
        vec4<f32>(hdr_safe(lit), 1.0),
        vec4<f32>(shaded.n, shaded.roughness),
        vec4<f32>(shaded.f0, shaded.specular_occlusion),
    );
}

@fragment
fn fs_main(in: TerrainVsOut) -> TerrainOut {
    return terrain_shade(in.clip, in.world_pos, in.rise, terrain_point_at(in.q));
}

// The ring's point data comes from the vertex stage, so it samples no texture of its own.
fn terrain_far_shade(in: TerrainFarVsOut) -> TerrainOut {
    var point = TerrainPoint(normalize(in.normal), in.weights_a, in.weights_b);
    if (terrain_walkable(in.world_pos)) {
        point = terrain_point_at(in.q);
    }
    return terrain_shade(in.clip, in.world_pos, in.rise, point);
}

@fragment
fn fs_far(in: TerrainFarVsOut) -> TerrainOut {
    return terrain_far_shade(in);
}

struct TerrainCaptureOut {
    @location(0) color: vec4<f32>,
    @location(1) normal_roughness: vec4<f32>,
    @location(2) specular: vec4<f32>,
    @location(3) emissive: vec4<f32>,
}

// The ground emits nothing, so the relight scales all of its colour.
fn terrain_captured(out: TerrainOut) -> TerrainCaptureOut {
    return TerrainCaptureOut(out.color, out.normal_roughness, out.specular, vec4<f32>(0.0));
}

@fragment
fn fs_capture(in: TerrainVsOut) -> TerrainCaptureOut {
    return terrain_captured(terrain_shade(in.clip, in.world_pos, in.rise, terrain_point_at(in.q)));
}

@fragment
fn fs_far_capture(in: TerrainFarVsOut) -> TerrainCaptureOut {
    return terrain_captured(terrain_far_shade(in));
}
