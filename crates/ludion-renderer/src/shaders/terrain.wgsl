// The ground in the scene pass: CDLOD patches (`snippets/terrain.wgsl`) with flat-colour layers,
// wetted by rain as the mesh is (`snippets/wet.wgsl`) and lit by the mesh shading into the scene
// pass's three targets, plus a probe capture's emissive one. There is no per-vertex buffer.

struct TerrainVsOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) world_pos: vec3<f32>,
    @location(1) q: vec2<f32>,
};

@vertex
fn vs_main(
    @location(0) patch_cell: vec4<u32>,
    @location(1) patch_morph: vec4<f32>,
    @location(2) patch_drop: vec4<f32>,
    @builtin(vertex_index) vi: u32,
) -> TerrainVsOut {
    let v = terrain_vertex(patch_cell, patch_morph, patch_drop, vi, camera.cam_pos.xz);
    return TerrainVsOut(camera.view_proj * vec4<f32>(v.world, 1.0), v.world, v.q);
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
}

// The layers blended by their weights at `q`. Filtered weights still sum to 1, so the blend is
// convex.
fn terrain_surface_at(q: vec2<f32>) -> TerrainSurface {
    let uv = terrain_uv(q);
    let a = textureSampleLevel(terrain_weights_a, terrain_sampler, uv, 0.0);
    let b = textureSampleLevel(terrain_weights_b, terrain_sampler, uv, 0.0);
    var weights = array<f32, 8>(a.x, a.y, a.z, a.w, b.x, b.y, b.z, b.w);
    let sum = dot(a, vec4<f32>(1.0)) + dot(b, vec4<f32>(1.0));
    let s = max(sum, 1e-4);
    var surface = TerrainSurface(vec3<f32>(0.0), 0.0, 0.0, 0.0);
    for (var i = 0u; i < terrain.layer_count; i++) {
        let w = weights[i] / s;
        let layer = terrain.layers[i];
        surface.albedo += layer.base_roughness.rgb * w;
        surface.roughness += layer.base_roughness.a * w;
        surface.metallic += layer.metallic_porosity.x * w;
        surface.porosity += layer.metallic_porosity.y * w;
    }
    return surface;
}

fn terrain_shade(in: TerrainVsOut) -> TerrainOut {
    var ao = 1.0;
    if (env.ao.x > 0.5) {
        ao = textureSampleLevel(ao_tex, env_samp, in.clip.xy * env.ao.yz, 0.0).r;
    }
    let surface = terrain_surface_at(in.q);
    let geometric = terrain_normal_at(in.q);
    let wet = surface_wetness(in.world_pos, geometric);
    let albedo = wet_albedo(surface.albedo, wet, surface.porosity);
    let roughness = wet_roughness(surface.roughness, surface.metallic, wet);
    var normal = geometric;
    if (env.ripple.z > 0.0 && wet > 0.0) {
        normal = ripple_normal(normal, geometric, in.world_pos, env.ripple.x, bitcast<u32>(env.ripple.y), env.ripple.z * wet);
    }
    let shaded = shade(
        in.world_pos,
        normal,
        albedo,
        vec3<f32>(roughness, surface.metallic, 0.0),
        ao,
        in.clip.xy,
        1.0,
    );
    var lit = shaded.lit;
    if (env.wet.w > 0.5) {
        lit = lit * rain_view_tint(in.world_pos);
    }
    return TerrainOut(
        vec4<f32>(hdr_safe(lit), 1.0),
        vec4<f32>(shaded.n, shaded.roughness),
        vec4<f32>(shaded.f0, shaded.specular_occlusion),
    );
}

@fragment
fn fs_main(in: TerrainVsOut) -> TerrainOut {
    return terrain_shade(in);
}

struct TerrainCaptureOut {
    @location(0) color: vec4<f32>,
    @location(1) normal_roughness: vec4<f32>,
    @location(2) specular: vec4<f32>,
    @location(3) emissive: vec4<f32>,
}

// The ground emits nothing, so the relight scales all of its colour.
@fragment
fn fs_capture(in: TerrainVsOut) -> TerrainCaptureOut {
    let out = terrain_shade(in);
    return TerrainCaptureOut(out.color, out.normal_roughness, out.specular, vec4<f32>(0.0));
}
