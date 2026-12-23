// What the slab-cloud sky draw and its march pass share: the `Sky` uniform, the
// atmosphere tables, the slab's parameters and textures, the march, and the pieces around it (the
// background, the band at the horizon, the composite). Composed after `view_ray`, `sky_gradient`,
// `clouds`, `atmosphere` and `cloud_march` (sky_cloud_march, sky_cloud_layer). The march's
// output is the light the slab scatters toward the eye (rgb) and the share of the background that
// gets through it (a), apart from the background, which the composite multiplies.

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
    // x = disc intensity, y = has-disc flag (1 = draw), z = 1 when the atmosphere is the sky and -1
    // when the gradient is computed from it, w = the horizon's angle from the camera's altitude, the
    // sky-view table's (0 without one).
    disc: vec4<f32>,
    // xyz = unit world-space camera forward, w = 1 under an orthographic projection (zero otherwise).
    view_forward: vec4<f32>,
    // The cloud layer's two lanes (`clouds.wgsl`); cloud_look.z = 0 draws no clouds.
    cloud_shape: vec4<f32>,
    cloud_look: vec4<f32>,
    // rgb = the shaded side's radiance, w = pad. It tints the band at the horizon, and the slab's
    // shaded side takes it as the cover closes (SLAB_COLOR_FROM..SLAB_COLOR_TO).
    cloud_color: vec4<f32>,
    // rgb = the sun's radiance, w = 1 when the scene has a sun.
    cloud_sun: vec4<f32>,
    // x = density, y = brightness, z = tint_variation, w = pad. Zero density draws no stars.
    stars: vec4<f32>,
    // rgb = the nebula's first colour, w = coverage. Zero coverage draws none.
    nebula_a: vec4<f32>,
    // rgb = the second colour, w = angular frequency, 1 / scale in radians.
    nebula_b: vec4<f32>,
    // x = the stars' seed, y = the nebula's seed, z = the number of sky bodies, w = pad.
    far_seed: vec4<u32>,
    // The inverse of projection times the view's rotation: the far field's ray, free of the eye's
    // position.
    far_inv_view_proj: mat4x4<f32>,
    // Four lanes per sky body (`sky_body_lanes`).
    bodies: array<vec4<f32>, 32>,
};
@group(0) @binding(0) var<uniform> sky: Sky;

@group(1) @binding(0) var atmosphere_t_lut: texture_2d<f32>;
@group(1) @binding(1) var atmosphere_sky_view: texture_2d<f32>;
@group(1) @binding(2) var atmosphere_samp: sampler;

struct SlabParams {
    // x = pad, y = bit 0 jitters the march's start and bit 1 skips empty sky (the volume only),
    // z = primary steps, w = steps toward the sun.
    flags: vec4<f32>,
};
@group(2) @binding(0) var<uniform> slab: SlabParams;
@group(2) @binding(1) var slab_coverage: texture_2d<f32>;
@group(2) @binding(2) var slab_detail: texture_3d<f32>;
@group(2) @binding(3) var slab_ambient: texture_2d<f32>;
@group(2) @binding(4) var slab_samp: sampler;

// How far the composite's upsample taps stand from a pixel's own position, in texels of the march.
const CLOUD_FILTER_TAP: f32 = 0.5;

// The coverage field is read at the footprint of the step this many steps along the ray would take,
// however few the march takes. Read at its own step, a 40 or 64 step march picks a coverage mip so
// blurred along a long, low ray that the small distant clouds fall below the threshold and vanish; at
// 128 the mip matches a 256-step march at the same resolution to within 1 % of the covered share, and
// 256 measured the same. A march of this many steps or more reads its own step.
const SLAB_FOOTPRINT_STEPS: f32 = 128.0;

// The march ends here however flat the ray.
const SLAB_MAX_DISTANCE: f32 = 40000.0;
// The ground under the layer, for the light it sends back up.
const SLAB_GROUND_ALBEDO: f32 = 0.25;

// What lights the slab's shaded side: the sky's own colours for broken cloud, easing into `color`
// (the radiance of an overcast's shaded side) as the authored cover closes over
// SLAB_COLOR_FROM..SLAB_COLOR_TO. A thin or broken cloud takes the sky's colour and lit rims; an
// overcast takes `color`, so the sky, the horizon band and the ground's ambient follow one number
// and a dark storm does not sit over pale ground. Under the atmosphere the frame's `color` has
// already followed the sun.
const SLAB_COLOR_FROM: f32 = 0.5;
const SLAB_COLOR_TO: f32 = 0.9;
// `color` scaled at the base and the top of the slab: a thick medium lit from all sides has radiance
// near its source, so a sunless overcast seen from below lands near `color`.
const SLAB_COLOR_BASE: f32 = 0.75;
const SLAB_COLOR_TOP: f32 = 1.6;
// A ray this far above the horizon sees the slab's full cover. Lower rays cross far more slab than
// sky overhead and would close every gap, so broken cover is cut by up to SLAB_CUT toward the horizon.
// The cut fades in over SLAB_CUT_IN (sparse cover has no gap to keep) and out over SLAB_CUT_OUT
// (cover that closed the sky stays closed).
const SLAB_CUT: f32 = 0.2;
const SLAB_CUT_IN: vec2<f32> = vec2<f32>(0.25, 0.5);
const SLAB_CUT_OUT: vec2<f32> = vec2<f32>(0.6, 0.85);
const SLAB_CUT_FULL_ELEVATION: f32 = 0.6;

// `cover` seen along a ray with this `dir.y`.
fn slab_cover_cut(cover: f32, dir_y: f32) -> f32 {
    let broken = smoothstep(SLAB_CUT_IN.x, SLAB_CUT_IN.y, cover)
        * (1.0 - smoothstep(SLAB_CUT_OUT.x, SLAB_CUT_OUT.y, cover));
    return cover * (1.0 - SLAB_CUT * broken * (1.0 - smoothstep(0.0, SLAB_CUT_FULL_ELEVATION, dir_y)));
}

struct VsOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) ndc: vec2<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) vi: u32) -> VsOut {
    let uv = vec2<f32>(f32((vi << 1u) & 2u), f32(vi & 2u));
    let ndc = uv * 2.0 - 1.0;
    var out: VsOut;
    out.clip = vec4<f32>(ndc.x, ndc.y, DEPTH_FAR, 1.0);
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
    shape: vec4<f32>,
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
    let dt_cov = (t1 - t0) / max(f32(steps), SLAB_FOOTPRINT_STEPS);
    var offset = 0.5;
    // An orthographic camera sees one direction, so one colour: a jitter would dither it.
    if ((u32(slab.flags.y) & 1u) != 0u && sky.view_forward.w < 0.5) {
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
    // About the gradient's mean over the upper hemisphere: two thirds of the way from horizon to zenith.
    let gradient = sky_gradient(
        vec3<f32>(0.0, 0.45, 0.0), sky.zenith.rgb, sky.horizon.rgb, sky.ground.rgb);
    if (physical) {
        let uv = atmosphere_multiscatter_uv(
            atmosphere_radius(middle), sun_dir.y, vec2<f32>(textureDimensions(slab_ambient)));
        above = irradiance * textureSampleLevel(slab_ambient, slab_samp, uv, 0.0).rgb
            + gradient * atmosphere_night(sun_dir.y);
        ground_sun *= atmosphere_sunlight(
            atmosphere_t_lut, atmosphere_samp, atmosphere_radius(0.0), sun_dir.y);
    } else {
        above = gradient;
    }
    // The layer's own shade keeps most of the sun off the ground under a heavy cover.
    ground_sun *= 1.0 - 0.9 * sky.cloud_shape.w;
    let below = SLAB_GROUND_ALBEDO * (ground_sun + above);

    var scattered = vec3<f32>(0.0);
    var through = 1.0;
    for (var i = 0u; i < steps; i++) {
        let t = t0 + (f32(i) + offset) * dt;
        let p = origin + dir * t;
        let footprint = max(dt_cov, t * pixel_angle);
        let density = slab_density(
            slab_coverage, slab_detail, slab_samp, p, bottom, top,
            shape, sky.cloud_look, footprint);
        if (density <= 0.0) {
            continue;
        }
        let h = (p.y - bottom) / (top - bottom);
        var source = above * mix(0.15, 1.0, h) + below * (1.0 - h) * 0.5;
        let lit = sky.cloud_color.rgb * mix(SLAB_COLOR_BASE, SLAB_COLOR_TOP, h);
        // The authored cover, not the cut one: the sky around the layer follows what the scene says.
        source = mix(source, lit, smoothstep(SLAB_COLOR_FROM, SLAB_COLOR_TO, sky.cloud_shape.w));
        if (has_sun) {
            var sun = irradiance;
            if (physical) {
                sun *= atmosphere_sunlight(
                    atmosphere_t_lut, atmosphere_samp, atmosphere_radius(p.y), sun_dir.y);
            }
            let depth = slab_light_depth(
                slab_coverage, slab_detail, slab_samp, p, sun_dir, bottom, top,
                shape, sky.cloud_look, u32(slab.flags.w));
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

// The unit world-space view ray through an NDC point.
fn slab_view_dir(ndc: vec2<f32>) -> vec3<f32> {
    let world_h = sky.inv_view_proj * vec4<f32>(ndc, DEPTH_FAR, 1.0);
    return normalize(view_from_eye(world_h.xyz / world_h.w - sky.cam_pos.xyz, sky.view_forward));
}

// Whether the atmosphere is the sky.
fn slab_physical() -> bool {
    return sky.disc.z > 0.5;
}

// The sky behind the clouds along `dir`: the authored gradient, the far field and the sun's disc, or
// the atmosphere and the far field.
fn slab_background(
    dir: vec3<f32>,
    far_dir: vec3<f32>,
    pixel_angle: f32,
    physical: bool,
) -> vec3<f32> {
    var color: vec3<f32>;
    if (physical) {
        let cam_r = atmosphere_radius(sky.cam_pos.y);
        let air = sky_view_sky(atmosphere_sky_view, atmosphere_samp, dir, sky.sun_dir.xyz, sky.disc.w,
            atmosphere_ground_share(dir.y, cam_r));
        color = air.rgb * sky.cloud_sun.rgb
            + sky_gradient(dir, sky.zenith.rgb, sky.horizon.rgb, sky.ground.rgb) * air.a
            + atmosphere_disc(
                dir, cam_r, sky.sun_dir, sky.cloud_sun.rgb, sky.disc.xy, atmosphere_t_lut, atmosphere_samp);
    } else {
        color = sky_gradient(dir, sky.zenith.rgb, sky.horizon.rgb, sky.ground.rgb);
    }
    if (sky_has_far()) {
        var far = sky_far(dir, far_dir, pixel_angle);
        // The air lies in front of the far field; under the gradient computed from it the planet's
        // ground still hides it.
        if (physical) {
            far *= atmosphere_transmittance(atmosphere_t_lut, atmosphere_samp,
                atmosphere_radius(sky.cam_pos.y), far_dir.y);
        } else if (sky.disc.z < -0.5) {
            far *= smoothstep(-0.002, 0.002, far_dir.y);
        }
        color += far;
    }
    if (!physical && sky.disc.y > 0.5) {
        let cos_ang = dot(dir, sky.sun_dir.xyz);
        let edge = sky.sun_dir.w;
        let soft = edge + (1.0 - edge) * 0.15 + 1e-5;
        let d = smoothstep(edge, soft, cos_ang);
        var light = vec3<f32>(sky.disc.x) * d;
        // Under the gradient computed from the air the disc is the transmitted sun's, and it sets.
        if (sky.disc.z < -0.5) {
            light *= sky.cloud_sun.rgb * smoothstep(-0.002, 0.002, dir.y);
        }
        color = color + light;
    }
    return color;
}

// Whether a ray sees the layer at all. A camera at or above it draws no clouds, like the flat layer
// above its plane.
fn slab_drawn(dir: vec3<f32>) -> bool {
    return sky.cloud_look.z > 0.5 && sky.cam_pos.y < sky.cloud_look.y && dir.y > 1e-5;
}

// How far the layer's own look has taken over from the background along `dir`.
fn slab_fade(dir: vec3<f32>) -> f32 {
    return smoothstep(0.03, 0.15, dir.y);
}

// An overcast reaches the horizon, as in the flat layer.
fn slab_band(color: vec3<f32>, fade: f32) -> vec3<f32> {
    if (sky.cloud_shape.w > 0.0) {
        return mix(color, sky.cloud_color.rgb, sky.cloud_shape.w * (1.0 - fade));
    }
    return color;
}

// The atmosphere's blend (`sky_atmosphere.wgsl`): the band and the masses (`color * a + rgb`) each
// stand over the clear sky, and `fade` passes from one to the other.
fn slab_over_band(color: vec3<f32>, cloud: vec4<f32>, fade: f32) -> vec3<f32> {
    let band = mix(color, sky.cloud_color.rgb, sky.cloud_shape.w);
    return mix(band, color * cloud.a + cloud.rgb, fade);
}

// Under the atmosphere the band runs on under the horizon. The planet's ground that takes over there
// is under the layer, so the cloud lights it.
fn slab_band_below(color: vec3<f32>, dir: vec3<f32>) -> vec3<f32> {
    if (sky.cloud_look.z > 0.5 && sky.cam_pos.y < sky.cloud_look.y && dir.y <= 1e-5) {
        let ground = atmosphere_ground_share(dir.y, atmosphere_radius(sky.cam_pos.y));
        return mix(color, sky.cloud_color.rgb * mix(1.0, ATMOSPHERE_GROUND_ALBEDO, ground),
            sky.cloud_shape.w * mix(1.0, sky.cloud_look.w, ground));
    }
    return color;
}

// The march of the layer along `dir`, with its cover cut toward the horizon.
fn slab_trace(dir: vec3<f32>, pixel: vec2<f32>, pixel_angle: f32, physical: bool) -> vec4<f32> {
    let bottom = sky.cloud_look.y;
    var shape = sky.cloud_shape;
    shape.w = slab_cover_cut(shape.w, dir.y);
    return march_slab(
        dir, pixel, pixel_angle, physical, bottom,
        bottom + SLAB_THICKNESS / sky.cloud_shape.z, shape);
}

// `color * a + rgb`, faded by `fade`, in the form that adds exactly 0 for a clear ray.
fn slab_composite(color: vec3<f32>, cloud: vec4<f32>, fade: f32) -> vec3<f32> {
    return color + (cloud.rgb - color * (1.0 - cloud.a)) * fade;
}
