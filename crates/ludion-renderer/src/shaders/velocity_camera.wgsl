// The camera's share of the velocity target: each pixel's surface is rebuilt from `scene_depth` and
// projected with the previous tick's camera. It covers everything that does not move by itself:
// statics, terrain and the sky. Moving meshes are redrawn over it by `velocity.wgsl`.
//
// The value is current uv minus previous uv over one whole tick.
//
// `VsOut` + `vs_main` come from `shaders/snippets/fullscreen_vs.wgsl`, `DEPTH_FAR` from
// `snippets/depth.wgsl`.

struct VelocityCamera {
    // Previous view-projection times the inverse of the current one that wrote `scene_depth`.
    reproject: mat4x4<f32>,
    // The same without the camera's shift, for the far end: the sky has no parallax.
    reproject_far: mat4x4<f32>,
    // `motion_blur.wgsl`'s `viewmodel_slice`: depth below it is the gun, which the camera carries
    // along and which gets no motion.
    viewmodel_slice: f32,
    pad0: f32,
    pad1: f32,
    pad2: f32,
};

@group(0) @binding(0) var vel_camera_depth: texture_depth_2d;
@group(0) @binding(1) var<uniform> vel_camera: VelocityCamera;

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let depth = textureLoad(vel_camera_depth, vec2<i32>(in.pos.xy), 0);
    if (depth < vel_camera.viewmodel_slice) {
        return vec4<f32>(0.0);
    }
    let uv = in.pos.xy / vec2<f32>(textureDimensions(vel_camera_depth));
    let now = vec4<f32>(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0, depth, 1.0);
    var previous: vec4<f32>;
    if (depth >= DEPTH_FAR) {
        previous = vel_camera.reproject_far * now;
    } else {
        previous = vel_camera.reproject * now;
    }
    // A point behind the previous camera is held just in front of it, and the length is capped so
    // the half-float target never overflows.
    let ndc = previous.xy / max(previous.w, 1e-4);
    let velocity = uv - vec2<f32>(ndc.x * 0.5 + 0.5, 0.5 - ndc.y * 0.5);
    let scale = min(1.0, 4.0 / max(length(velocity), 1e-6));
    return vec4<f32>(velocity * scale, 0.0, 0.0);
}
