// The sky draw over the slab march (`sky_cloud_march.wgsl`, at a fraction of the render extent): the
// background, the horizon band and the composite, with the clouds read from the march through a small
// tent filter. It holds no state.

@group(3) @binding(0) var cloud_layer: texture_2d<f32>;
@group(3) @binding(1) var cloud_layer_samp: sampler;

// The march at a pixel: the mean of four bilinear taps CLOUD_FILTER_TAP of a march texel around it.
fn cloud_layer_at(uv: vec2<f32>) -> vec4<f32> {
    let d = CLOUD_FILTER_TAP / vec2<f32>(textureDimensions(cloud_layer));
    return 0.25 * (
        textureSampleLevel(cloud_layer, cloud_layer_samp, uv + vec2<f32>(d.x, d.y), 0.0)
        + textureSampleLevel(cloud_layer, cloud_layer_samp, uv + vec2<f32>(-d.x, d.y), 0.0)
        + textureSampleLevel(cloud_layer, cloud_layer_samp, uv + vec2<f32>(d.x, -d.y), 0.0)
        + textureSampleLevel(cloud_layer, cloud_layer_samp, uv + vec2<f32>(-d.x, -d.y), 0.0));
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let dir = slab_view_dir(in.ndc);
    let far_dir = sky_far_dir(in.ndc, sky.far_inv_view_proj, sky.view_forward);
    let pixel_angle = sky_pixel_angle(far_dir);
    let physical = slab_physical();
    var color = slab_background(dir, far_dir, pixel_angle, physical);
    if (slab_drawn(dir)) {
        let fade = slab_fade(dir);
        var cloud = vec4<f32>(0.0, 0.0, 0.0, 1.0);
        if (fade > 0.0) {
            let uv = vec2<f32>(in.ndc.x * 0.5 + 0.5, 0.5 - in.ndc.y * 0.5);
            cloud = cloud_layer_at(uv);
        }
        if (physical || sky.disc.z < -0.5) {
            color = slab_over_band(color, cloud, fade);
        } else {
            color = slab_composite(slab_band(color, fade), cloud, fade);
        }
    } else if (physical || sky.disc.z < -0.5) {
        color = slab_band_below(color, dir);
    }
    return vec4<f32>(color, 1.0);
}
