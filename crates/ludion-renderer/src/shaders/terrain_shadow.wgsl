// The ground in the sun's shadow maps: unmorphed patches of one level per map, lowered by their
// corner drops (`terrain.rs` § Shadows). Depth only, with no fragment stage. Group 0 is
// `shadow.wgsl`'s.

struct ShadowView {
    light_space: mat4x4<f32>,
};

@group(0) @binding(0) var<uniform> shadow_view: ShadowView;

@vertex
fn vs_main(
    @location(0) patch_cell: vec4<u32>,
    @location(1) patch_morph: vec4<f32>,
    @location(2) patch_drop: vec4<f32>,
    @builtin(vertex_index) vi: u32,
) -> @builtin(position) vec4<f32> {
    // A zero morph rate never reads the eye.
    let v = terrain_vertex(patch_cell, patch_morph, patch_drop, vi, vec2<f32>(0.0));
    return shadow_view.light_space * vec4<f32>(v.world, 1.0);
}
