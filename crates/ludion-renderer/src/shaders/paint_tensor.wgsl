// The painterly filter, pass 1: the structure tensor of the composited image. `paint_filter` smooths
// it and takes its eigenvectors, which orient each pixel's brush stroke along the local edge
// (Kyprianidis, Semmo, Kang, Döllner, "Anisotropic Kuwahara Filtering with Polynomial Weighting
// Functions", 2010).
//
// A Sobel gradient per RGB channel, over the square root of the clamped colour: the composite hands
// over linear light, where an edge in shadow would barely register. `sqrt` rather than the exact sRGB
// curve, because only the ratios between gradients matter and `sqrt` costs no `pow`.
//
// The output is `(Σ fx², Σ fx·fy, Σ fy², film)`; the alpha is the source's film weight, carried
// through. Every fetch is a `textureLoad` with clamped coordinates, so the sampler binding is unused.
//
// `VsOut` + `vs_main` come from the shared `shaders/snippets/fullscreen_vs.wgsl`.

struct PaintTensorParams {
    // (1 / width, 1 / height, width, height) of the target, which is the source's extent.
    rt_metrics: vec4<f32>,
};

@group(0) @binding(0) var paint_tensor_src: texture_2d<f32>;
@group(0) @binding(1) var paint_tensor_samp: sampler;
@group(0) @binding(2) var<uniform> paint_tensor_params: PaintTensorParams;

fn paint_tensor_texel(at: vec2<i32>) -> vec3<f32> {
    let last = vec2<i32>(paint_tensor_params.rt_metrics.zw) - vec2<i32>(1);
    let texel = textureLoad(paint_tensor_src, clamp(at, vec2<i32>(0), last), 0).rgb;
    return sqrt(clamp(texel, vec3<f32>(0.0), vec3<f32>(1.0)));
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let p = vec2<i32>(in.pos.xy);
    let nw = paint_tensor_texel(p + vec2<i32>(-1, -1));
    let n = paint_tensor_texel(p + vec2<i32>(0, -1));
    let ne = paint_tensor_texel(p + vec2<i32>(1, -1));
    let w = paint_tensor_texel(p + vec2<i32>(-1, 0));
    let e = paint_tensor_texel(p + vec2<i32>(1, 0));
    let sw = paint_tensor_texel(p + vec2<i32>(-1, 1));
    let s = paint_tensor_texel(p + vec2<i32>(0, 1));
    let se = paint_tensor_texel(p + vec2<i32>(1, 1));
    let fx = ((ne + 2.0 * e + se) - (nw + 2.0 * w + sw)) * 0.25;
    let fy = ((sw + 2.0 * s + se) - (nw + 2.0 * n + ne)) * 0.25;
    return vec4<f32>(dot(fx, fx), dot(fx, fy), dot(fy, fy), textureLoad(paint_tensor_src, p, 0).a);
}
