// The reduced painterly path's last pass, at the full render extent: the filtered colour
// (`paint_filter`, run at reduced extent) is magnified bilinearly and blended over the source by the
// depth falloff, so the near fade and the viewmodel's edge stay per pixel. It then owns the grain and
// the dither exactly as `paint_filter` does at full extent.
//
// `VsOut` + `vs_main` come from `shaders/snippets/fullscreen_vs.wgsl`; `BAYER4` from `bayer.wgsl`;
// the sRGB curves from `srgb.wgsl`; the grain and dither from `output_encode.wgsl`;
// `world_from_depth` from `world_from_depth.wgsl`; `paint_strength` from `paint_falloff.wgsl`.

struct PaintBlendParams {
    // The fields mean what `PaintFilterParams`' do.
    inv_view_proj: mat4x4<f32>,
    cam_pos: vec3<f32>,
    viewmodel_slice: f32,
    view_forward: vec4<f32>,
    strength: f32,
    near: f32,
    grain: f32,
    grain_size: f32,
    dither: u32,
    grain_animated: u32,
    grain_tick: u32,
    film_pass: u32,
};

@group(0) @binding(0) var paint_blend_src: texture_2d<f32>;
@group(0) @binding(1) var paint_blend_filtered: texture_2d<f32>;
@group(0) @binding(2) var paint_blend_depth: texture_depth_2d;
@group(0) @binding(3) var paint_blend_samp: sampler;
@group(0) @binding(4) var<uniform> paint_blend_params: PaintBlendParams;

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let p = vec2<i32>(in.pos.xy);
    let uv = in.pos.xy / vec2<f32>(textureDimensions(paint_blend_src));
    let source = textureLoad(paint_blend_src, p, 0);
    // The composite's film weight rides the source alpha.
    let film = source.a;

    var color = clamp(source.rgb, vec3<f32>(0.0), vec3<f32>(1.0));
    let strength = paint_strength(
        textureLoad(paint_blend_depth, p, 0),
        uv,
        paint_blend_params.inv_view_proj,
        paint_blend_params.cam_pos,
        paint_blend_params.view_forward,
        paint_blend_params.viewmodel_slice,
        paint_blend_params.strength,
        paint_blend_params.near,
    );
    if (strength > 0.0) {
        let painted = textureSampleLevel(paint_blend_filtered, paint_blend_samp, uv, 0.0).rgb;
        color = mix(color, painted, strength);
    }
    if (paint_blend_params.grain != 0.0 || paint_blend_params.dither != 0u) {
        color = encoded_output(
            color,
            in.pos.xy,
            paint_blend_params.grain * film,
            paint_blend_params.grain_size,
            paint_blend_params.dither,
            f32(textureDimensions(paint_blend_src).y),
            paint_blend_params.grain_animated,
            paint_blend_params.grain_tick,
        );
    }
    return vec4<f32>(color, select(1.0, film, paint_blend_params.film_pass != 0u));
}
