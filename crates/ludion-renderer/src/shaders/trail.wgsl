// Weapon trails: world-space ribbon triangles built on the CPU, unlit, premultiplied.
//
// The `Camera` uniform (@group 0) and `transparent_layer` are shared snippets composed ahead of this
// file. One pipeline draws alpha and additive trails: an additive vertex withholds the output alpha,
// which under `(One, OneMinusSrcAlpha)` turns the `over` blend into a plain add, as particles do.

struct VsOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) color: vec4<f32>,
    @location(1) @interpolate(flat) additive: f32,
};

struct VsIn {
    @location(0) position: vec3<f32>,
    @location(1) color: vec4<f32>,
    @location(2) additive: f32,
    @location(3) medium: f32,
};

@vertex
fn vs_main(in: VsIn) -> VsOut {
    var out: VsOut;
    out.clip = camera.view_proj * vec4<f32>(in.position, 1.0);
    out.color = in.color;
    out.additive = in.additive;
    return out;
}

// The transparent layer's twin of the vertex stage (`snippets/transparent_layer.wgsl`), with the
// world position the distance is measured at.
struct DepthOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) color: vec4<f32>,
    @location(1) @interpolate(flat) additive: f32,
    @location(2) world: vec3<f32>,
    @location(3) @interpolate(flat) medium: f32,
};

@vertex
fn vs_depth(in: VsIn) -> DepthOut {
    var out: DepthOut;
    out.clip = camera.view_proj * vec4<f32>(in.position, 1.0);
    out.color = in.color;
    out.additive = in.additive;
    out.world = in.position;
    out.medium = in.medium;
    return out;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let w = clamp(in.color.a, 0.0, 1.0);
    return vec4<f32>(in.color.rgb * w, select(w, 0.0, in.additive > 0.5));
}

// The twin of `fs_main`: an additive trail claims its brightest added channel, clamped to 1, as an
// additive particle does.
@fragment
fn fs_depth(in: DepthOut) -> @location(0) vec4<f32> {
    var w = clamp(in.color.a, 0.0, 1.0);
    if (in.additive > 0.5) {
        let rgb = in.color.rgb * w;
        w = w * min(1.0, max(rgb.r, max(rgb.g, rgb.b)));
    }
    return transparent_layer(in.world, w, in.medium);
}
