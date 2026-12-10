// The painterly filter's strength at a pixel, binding-free: the caller passes its depth sample and its
// uniform's values. It fades in over `near` metres from the camera and is zero on the viewmodel.
// Shared by `paint_filter` (full extent) and `paint_blend` (reduced). Needs `world_from_depth.wgsl`
// ahead of it.

// The distance from the lens, as `dof_coc.wgsl` measures it. `view_forward.xyz` is the unit view
// direction and `.w` is 1 under an orthographic camera.
fn paint_view_distance(world: vec3<f32>, cam_pos: vec3<f32>, view_forward: vec4<f32>) -> f32 {
    let to_point = world - cam_pos;
    if (view_forward.w > 0.5) {
        return dot(to_point, view_forward.xyz);
    }
    return length(to_point);
}

fn paint_strength(
    depth: f32,
    uv: vec2<f32>,
    inv_view_proj: mat4x4<f32>,
    cam_pos: vec3<f32>,
    view_forward: vec4<f32>,
    viewmodel_slice: f32,
    strength: f32,
    near: f32,
) -> f32 {
    if (depth < viewmodel_slice) {
        return 0.0;
    }
    if (near <= 0.0 || depth >= 1.0) {
        return strength;
    }
    let world = world_from_depth(uv, depth, inv_view_proj);
    return strength * smoothstep(0.0, near, paint_view_distance(world, cam_pos, view_forward));
}
