// The plain motion-blur gather: taps of `scene` along each pixel's motion, in linear HDR, centred on
// the pixel so a spinning part drifts least along its radius.
//
// A nearer surface joins a farther pixel only as far as its own streak reaches, so a sharp followed
// object never leaks into the moving background behind it. Lengths are in units of the frame's
// height, so a render scale changes no look.
//
// `VsOut` + `vs_main` come from `shaders/snippets/fullscreen_vs.wgsl`, `hdr_safe` from
// `snippets/hdr.wgsl`.

struct MotionBlurParams {
    // Width over height of the render extent.
    aspect: f32,
    // Share of one tick's motion that is blurred.
    shutter: f32,
    // Longest streak, as a fraction of the height.
    max_streak: f32,
    samples: u32,
    // One render pixel, as a fraction of the height.
    texel: f32,
    // The frame's viewmodel depth slice (0 without a viewmodel): depth below it is the gun, which
    // neither blurs nor smears into anything.
    viewmodel_slice: f32,
    pad0: f32,
    pad1: f32,
    // The `z` and `w` rows of the inverse projection that turn a depth into a view distance.
    view_z: vec4<f32>,
};

@group(0) @binding(0) var motion_scene: texture_2d<f32>;
@group(0) @binding(1) var motion_velocity: texture_2d<f32>;
@group(0) @binding(2) var motion_depth: texture_depth_2d;
// Never sampled: the fullscreen binding convention puts a sampler before the uniform.
@group(0) @binding(3) var motion_samp: sampler;
@group(0) @binding(4) var<uniform> motion_params: MotionBlurParams;

// The streak of one texel, in height units.
fn motion_streak(texel: vec2<i32>) -> vec2<f32> {
    let velocity = textureLoad(motion_velocity, texel, 0).rg;
    let streak = velocity * vec2<f32>(motion_params.aspect, 1.0) * motion_params.shutter;
    let reach = length(streak);
    if (reach <= motion_params.max_streak) {
        return streak;
    }
    return streak * (motion_params.max_streak / reach);
}

fn motion_view_distance(depth: f32) -> f32 {
    let z = motion_params.view_z;
    return -(z.x * depth + z.y) / (z.z * depth + z.w);
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let here = vec2<i32>(in.pos.xy);
    let centre = textureLoad(motion_scene, here, 0);
    let depth = textureLoad(motion_depth, here, 0);
    let streak = motion_streak(here);
    let extent = length(streak);
    // Returned untouched, so a still pixel keeps its exact bytes.
    if (depth < motion_params.viewmodel_slice || extent < 0.5 * motion_params.texel) {
        return centre;
    }
    let z_centre = motion_view_distance(depth);
    let dims = vec2<i32>(textureDimensions(motion_depth));
    let uv = in.pos.xy / vec2<f32>(dims);
    let step_uv = streak / vec2<f32>(motion_params.aspect, 1.0);
    var sum = hdr_safe(centre.rgb);
    var weight = 1.0;
    for (var i = 0u; i < motion_params.samples; i = i + 1u) {
        let t = (f32(i) + 0.5) / f32(motion_params.samples) - 0.5;
        let tap = uv + t * step_uv;
        if (any(tap < vec2<f32>(0.0)) || any(tap > vec2<f32>(1.0))) {
            continue;
        }
        let texel = clamp(vec2<i32>(tap * vec2<f32>(dims)), vec2<i32>(0), dims - vec2<i32>(1));
        let tap_depth = textureLoad(motion_depth, texel, 0);
        if (tap_depth < motion_params.viewmodel_slice) {
            continue;
        }
        let z_tap = motion_view_distance(tap_depth);
        let front = smoothstep(0.01, 0.05, (z_centre - z_tap) / z_centre);
        // A nearer surface arrives as far as its own streak does, and a still one not at all.
        let own = length(motion_streak(texel));
        let arrives = clamp((0.5 * own - abs(t) * extent) / motion_params.texel + 1.0, 0.0, 1.0)
            * clamp(0.5 * own / motion_params.texel, 0.0, 1.0);
        let w = mix(1.0, arrives, front);
        // The texel that classified the tap: a filtered fetch would blend in a neighbour whose depth
        // and motion were never weighed, and fringe a sharp silhouette.
        sum = sum + w * hdr_safe(textureLoad(motion_scene, texel, 0).rgb);
        weight = weight + w;
    }
    return vec4<f32>(sum / weight, centre.a);
}
