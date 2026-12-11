// The sky with the cloud layer marched as a slab (`snippets/cloud_march.wgsl`) in place of the flat
// plane. Drawn only under the dev-only `LUDION_SPIKE_CLOUDS=slab` switch
// (`Plan/volumetric-clouds-and-sky.md`). The background is the physical atmosphere when its switch is
// on too, else the authored gradient. It holds no state: the march depends on the frame data and the
// pixel alone.

struct Sky {
    // Inverse view-projection, to turn an NDC point back into a world-space view ray.
    inv_view_proj: mat4x4<f32>,
    // World-space camera position (xyz).
    cam_pos: vec4<f32>,
    // Gradient colors (rgb), linear HDR.
    zenith: vec4<f32>,
    horizon: vec4<f32>,
    ground: vec4<f32>,
    // xyz = normalized direction toward the sun/moon (−sun travel direction); w = cos(disc half-angle).
    sun_dir: vec4<f32>,
    // x = disc intensity, y = has-disc flag (1 = draw), zw = pad.
    disc: vec4<f32>,
    // xyz = unit world-space camera forward, w = 1 under an orthographic projection (zero otherwise).
    view_forward: vec4<f32>,
    // The cloud layer's two lanes (`clouds.wgsl`); cloud_look.z = 0 draws no clouds.
    cloud_shape: vec4<f32>,
    cloud_look: vec4<f32>,
    // rgb = the shaded side's radiance, w = pad. The flat layer's shade colour: it tints the band at
    // the horizon, and the slab itself is lit from the sun and the sky instead.
    cloud_color: vec4<f32>,
    // rgb = the sun's radiance, w = 1 when the scene has a sun.
    cloud_sun: vec4<f32>,
};
@group(0) @binding(0) var<uniform> sky: Sky;

@group(1) @binding(0) var atmosphere_t_lut: texture_2d<f32>;
@group(1) @binding(1) var atmosphere_ms_lut: texture_2d<f32>;
@group(1) @binding(2) var atmosphere_samp: sampler;

struct SlabParams {
    // x = 1 when the atmosphere is the sky, y = bit 0 jitters the march's start and bit 1 skips empty
    // sky (the volume only), z = primary steps, w = light steps (the volume only).
    flags: vec4<f32>,
};
@group(2) @binding(0) var<uniform> slab: SlabParams;
@group(2) @binding(1) var slab_coverage: texture_2d<f32>;
@group(2) @binding(2) var slab_detail: texture_3d<f32>;
@group(2) @binding(3) var slab_ambient: texture_2d<f32>;
@group(2) @binding(4) var slab_samp: sampler;

// The march ends here however flat the ray.
const SLAB_MAX_DISTANCE: f32 = 40000.0;
// The ground under the layer, for the light it sends back up.
const SLAB_GROUND_ALBEDO: f32 = 0.25;

struct VsOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) ndc: vec2<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) vi: u32) -> VsOut {
    let uv = vec2<f32>(f32((vi << 1u) & 2u), f32(vi & 2u));
    let ndc = uv * 2.0 - 1.0;
    var out: VsOut;
    out.clip = vec4<f32>(ndc.x, ndc.y, 1.0, 1.0);
    out.ndc = ndc;
    return out;
}

// What the slab scatters toward the eye along `dir` (rgb) and the share of the background that gets
// through it (a).
fn march_slab(
    dir: vec3<f32>,
    pixel: vec2<f32>,
    pixel_angle: f32,
    physical: bool,
    bottom: f32,
    top: f32,
) -> vec4<f32> {
    let origin = sky.cam_pos.xyz;
    let span = slab_interval(origin, dir, bottom, top);
    let t0 = span.x;
    let t1 = min(span.y, SLAB_MAX_DISTANCE);
    if (!(t1 > t0)) {
        return vec4<f32>(0.0, 0.0, 0.0, 1.0);
    }
    let steps = u32(slab.flags.z);
    let dt = (t1 - t0) / f32(steps);
    var offset = 0.5;
    if ((u32(slab.flags.y) & 1u) != 0u) {
        offset = cloud_march_jitter(pixel);
    }

    let has_sun = sky.cloud_sun.w > 0.5;
    let sun_dir = sky.sun_dir.xyz;
    // The sun's irradiance, in both sky modes, so the clouds and the lit ground agree.
    let irradiance = select(vec3<f32>(0.0), sky.cloud_sun.rgb * SKY_GAIN, has_sun);
    let cos_sun = dot(dir, sun_dir);
    let middle = 0.5 * (bottom + top);

    // The sky's light on the slab from above, and the ground's from below.
    var above: vec3<f32>;
    var ground_sun = vec3<f32>(0.0);
    if (has_sun) {
        ground_sun = sky.cloud_sun.rgb * max(sun_dir.y, 0.0);
    }
    if (physical) {
        let uv = atmosphere_multiscatter_uv(
            atmosphere_radius(middle), sun_dir.y, vec2<f32>(textureDimensions(slab_ambient)));
        above = irradiance * textureSampleLevel(slab_ambient, slab_samp, uv, 0.0).rgb;
        ground_sun *= atmosphere_transmittance(
            atmosphere_t_lut, atmosphere_samp, atmosphere_radius(0.0), sun_dir.y);
    } else {
        // About the gradient's mean over the upper hemisphere: two thirds of the way from horizon to zenith.
        above = sky_gradient(
            vec3<f32>(0.0, 0.45, 0.0), sky.zenith.rgb, sky.horizon.rgb, sky.ground.rgb);
    }
    // The layer's own shade keeps most of the sun off the ground under a heavy cover.
    ground_sun *= 1.0 - 0.9 * sky.cloud_shape.w;
    let below = SLAB_GROUND_ALBEDO * (ground_sun + above);

    var scattered = vec3<f32>(0.0);
    var through = 1.0;
    for (var i = 0u; i < steps; i++) {
        let t = t0 + (f32(i) + offset) * dt;
        let p = origin + dir * t;
        let footprint = max(dt, t * pixel_angle);
        let density = slab_density(
            slab_coverage, slab_detail, slab_samp, p, bottom, top,
            sky.cloud_shape, sky.cloud_look, footprint);
        if (density <= 0.0) {
            continue;
        }
        let h = (p.y - bottom) / (top - bottom);
        var source = above * mix(0.15, 1.0, h) + below * (1.0 - h) * 0.5;
        if (has_sun) {
            var sun = irradiance;
            if (physical) {
                sun *= atmosphere_transmittance(
                    atmosphere_t_lut, atmosphere_samp, atmosphere_radius(p.y), sun_dir.y);
            }
            let depth = slab_light_depth(
                slab_coverage, slab_detail, slab_samp, p, sun_dir, bottom, top,
                sky.cloud_shape, sky.cloud_look);
            source += sun * slab_sun_scatter(cos_sun, depth);
        }
        // Cloud droplets absorb almost nothing: the source integrated over the step, all of the
        // extinction being scattering.
        let step_t = exp(-density * SLAB_EXTINCTION * dt);
        scattered += through * source * (1.0 - step_t);
        through *= step_t;
        if (through < 0.01) {
            through = 0.0;
            break;
        }
    }
    return vec4<f32>(scattered, through);
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let world_h = sky.inv_view_proj * vec4<f32>(in.ndc, 1.0, 1.0);
    let dir = normalize(view_from_eye(world_h.xyz / world_h.w - sky.cam_pos.xyz, sky.view_forward));
    // The angle a pixel spans. Taken here: derivatives need uniform control flow.
    let pixel_angle = length(fwidth(dir)) * 0.7;

    let physical = slab.flags.x > 0.5 && sky.cloud_sun.w > 0.5;
    var color: vec3<f32>;
    if (physical) {
        color = atmosphere_background(
            dir, sky.cam_pos.y, sky.sun_dir, sky.cloud_sun.rgb, sky.disc.xy,
            atmosphere_t_lut, atmosphere_ms_lut, atmosphere_samp);
    } else {
        color = sky_gradient(dir, sky.zenith.rgb, sky.horizon.rgb, sky.ground.rgb);
        if (sky.disc.y > 0.5) {
            let cos_ang = dot(dir, sky.sun_dir.xyz);
            let edge = sky.sun_dir.w;
            let soft = edge + (1.0 - edge) * 0.15 + 1e-5;
            let d = smoothstep(edge, soft, cos_ang);
            color = color + vec3<f32>(sky.disc.x) * d;
        }
    }

    if (sky.cloud_look.z > 0.5) {
        let thickness = SLAB_THICKNESS / sky.cloud_shape.z;
        let bottom = sky.cloud_look.y - 0.5 * thickness;
        // A camera inside or above the slab draws no clouds, like the flat layer above its plane.
        if (sky.cam_pos.y < bottom && dir.y > 1e-5) {
            let fade = smoothstep(0.03, 0.15, dir.y);
            // Overcast reaches the horizon, as in the flat layer.
            if (sky.cloud_shape.w > 0.0) {
                color = mix(color, sky.cloud_color.rgb, sky.cloud_shape.w * (1.0 - fade));
            }
            if (fade > 0.0) {
                let cloud = march_slab(
                    dir, in.clip.xy, pixel_angle, physical, bottom, bottom + thickness);
                // `color * a + rgb`, faded by `fade`, in the form that adds exactly 0 for a clear ray.
                color += (cloud.rgb - color * (1.0 - cloud.a)) * fade;
            }
        }
    }

    return vec4<f32>(color, 1.0);
}
