// The ground in the decal receiver-id pass: the prepass's vertex stages, writing the terrain's id
// where the redraw is the visible surface (`decal_receiver.wgsl`'s depth test).

// The opaque pass's depth, at the render extent (loaded, never filtered).
@group(1) @binding(0) var recv_depth: texture_depth_2d;

// Mirrors `scene.rs::TERRAIN_RECEIVER`, plus the 1 every receiver id carries.
const TERRAIN_RECEIVER_ID: f32 = 8388607.0;

// `decal_receiver.wgsl`'s.
const DEPTH_SLACK: f32 = 1e-3;
const DEPTH_FLOOR: f32 = 1e-7;

@vertex
fn vs_main(
    @location(0) patch_cell: vec4<u32>,
    @location(1) patch_morph: vec4<f32>,
    @location(2) patch_drop: vec4<f32>,
    @builtin(vertex_index) vi: u32,
) -> @builtin(position) vec4<f32> {
    let v = terrain_vertex(patch_cell, patch_morph, patch_drop, vi, camera.cam_pos.xz);
    return camera.view_proj * vec4<f32>(v.world, 1.0);
}

@vertex
fn vs_far(
    @location(0) patch_cell: vec4<u32>,
    @location(1) patch_morph: vec4<f32>,
    @builtin(vertex_index) vi: u32,
) -> @builtin(position) vec4<f32> {
    let v = terrain_far_vertex(patch_cell, patch_morph, vi, camera.cam_pos.xz);
    return camera.view_proj * vec4<f32>(v.world, 1.0);
}

@fragment
fn fs_main(@builtin(position) clip: vec4<f32>) -> @location(0) vec4<f32> {
    let scene = textureLoad(recv_depth, vec2<i32>(clip.xy), 0);
    if (abs(clip.z - scene) > DEPTH_SLACK * (1.0 - scene) + DEPTH_FLOOR) {
        discard;
    }
    return vec4<f32>(TERRAIN_RECEIVER_ID, 0.0, 0.0, 0.0);
}
