// The ground in the depth+normal prepass: the scene pass's vertex stage, writing world-space
// normals in `prepass.wgsl`'s convention.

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

@fragment
fn fs_main(in: TerrainVsOut) -> @location(0) vec4<f32> {
    return vec4<f32>(terrain_normal_at(in.q), 1.0);
}

struct TerrainFarVsOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) world_pos: vec3<f32>,
    @location(1) q: vec2<f32>,
    @location(2) normal: vec3<f32>,
};

@vertex
fn vs_far(
    @location(0) patch_cell: vec4<u32>,
    @location(1) patch_morph: vec4<f32>,
    @builtin(vertex_index) vi: u32,
) -> TerrainFarVsOut {
    let v = terrain_far_vertex(patch_cell, patch_morph, vi, camera.cam_pos.xz);
    return TerrainFarVsOut(camera.view_proj * vec4<f32>(v.world, 1.0), v.world, v.q, v.normal);
}

@fragment
fn fs_far(in: TerrainFarVsOut) -> @location(0) vec4<f32> {
    var normal = normalize(in.normal);
    if (terrain_walkable(in.world_pos)) {
        normal = terrain_normal_at(in.q);
    }
    return vec4<f32>(normal, 1.0);
}
