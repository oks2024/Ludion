// The slab march on its own, at a fraction of the render extent: the light the layer scatters toward
// the eye (rgb) and the share of the background that gets through (a), `(0, 0, 0, 1)` where it marches
// nothing. No background and no `fade`: `sky_cloud_layer.wgsl` composites it at full resolution, so
// stars and bodies can sit between the two. It holds no state.

struct CloudTier {
    // xy = this pass's extent in texels, z = 1 to skip the texels geometry covers, w = pad.
    extent: vec4<f32>,
};
@group(3) @binding(0) var cloud_depth: texture_depth_2d;
@group(3) @binding(1) var<uniform> cloud_tier: CloudTier;

// Whether every full-resolution texel that can reach the composite through this march texel is
// covered by geometry: a bilinear tap at CLOUD_FILTER_TAP reads a texel up to one more away.
fn cloud_texel_covered(texel: vec2<f32>) -> bool {
    let full = vec2<f32>(textureDimensions(cloud_depth));
    let ratio = full / cloud_tier.extent.xy;
    let centre = (texel + 0.5) * ratio;
    let reach = ratio * (CLOUD_FILTER_TAP + 1.0);
    let lo = vec2<i32>(max(floor(centre - reach), vec2<f32>(0.0)));
    let hi = vec2<i32>(min(ceil(centre + reach), full) - vec2<f32>(1.0));
    for (var y = lo.y; y <= hi.y; y++) {
        for (var x = lo.x; x <= hi.x; x++) {
            if (depth_order(textureLoad(cloud_depth, vec2<i32>(x, y), 0)) >= DEPTH_ORDER_FAR) {
                return false;
            }
        }
    }
    return true;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let dir = slab_view_dir(in.ndc);
    let pixel_angle = length(fwidth(dir)) * 0.7;
    if (!slab_drawn(dir) || slab_fade(dir) <= 0.0) {
        return vec4<f32>(0.0, 0.0, 0.0, 1.0);
    }
    if (cloud_tier.extent.z > 0.5 && cloud_texel_covered(floor(in.clip.xy))) {
        return vec4<f32>(0.0, 0.0, 0.0, 1.0);
    }
    return slab_trace(dir, in.clip.xy, pixel_angle, slab_physical());
}
