// The reduced painterly path's downsample: one bilinear tap at the target texel's centre, an exact
// 2×2 box at half extent (the floor of `QualityParams::paint_scale`). The alpha is the source's film
// weight, carried through.
//
// `VsOut` + `vs_main` come from the shared `shaders/snippets/fullscreen_vs.wgsl`.

struct PaintDownParams {
    // (1 / width, 1 / height, width, height) of the target.
    rt_metrics: vec4<f32>,
};

@group(0) @binding(0) var paint_down_src: texture_2d<f32>;
@group(0) @binding(1) var paint_down_samp: sampler;
@group(0) @binding(2) var<uniform> paint_down_params: PaintDownParams;

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let uv = in.pos.xy * paint_down_params.rt_metrics.xy;
    return textureSampleLevel(paint_down_src, paint_down_samp, uv, 0.0);
}
