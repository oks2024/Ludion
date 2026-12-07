// The ground in the scene pass: CDLOD patches (`snippets/terrain.wgsl`) with a flat material, lit by the
// mesh shading into the scene pass's three targets, plus a probe capture's emissive one. There is no
// per-vertex buffer.

struct TerrainVsOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) world_pos: vec3<f32>,
    @location(1) q: vec2<f32>,
};

@vertex
fn vs_main(
    @location(0) patch_cell: vec4<u32>,
    @location(1) patch_morph: vec4<f32>,
    @builtin(vertex_index) vi: u32,
) -> TerrainVsOut {
    let v = terrain_vertex(patch_cell, patch_morph, vi, camera.cam_pos.xz);
    return TerrainVsOut(camera.view_proj * vec4<f32>(v.world, 1.0), v.world, v.q);
}

struct TerrainOut {
    @location(0) color: vec4<f32>,
    @location(1) normal_roughness: vec4<f32>,
    @location(2) specular: vec4<f32>,
}

fn terrain_shade(in: TerrainVsOut) -> TerrainOut {
    var ao = 1.0;
    if (env.ao.x > 0.5) {
        ao = textureSampleLevel(ao_tex, env_samp, in.clip.xy * env.ao.yz, 0.0).r;
    }
    let shaded = shade(
        in.world_pos,
        terrain_normal_at(in.q),
        terrain.base_color,
        vec3<f32>(terrain.roughness, 0.0, 0.0),
        ao,
        in.clip.xy,
        1.0,
    );
    return TerrainOut(
        vec4<f32>(hdr_safe(shaded.lit), 1.0),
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
