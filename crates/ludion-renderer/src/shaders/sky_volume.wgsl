// The sky with the cloud layer marched as a deep volume in place of the flat plane. Drawn only under
// the dev-only `LUDION_SPIKE_CLOUDS=volume` switch
// (`Plan/volumetric-clouds-and-sky.md`). The background is the physical atmosphere when it is the sky,
// else the authored gradient. It holds no state: the march depends on the frame data and the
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
    // x = disc intensity, y = has-disc flag (1 = draw), z = 1 when the atmosphere is the sky and -1
    // when the gradient is computed from it, w = the horizon's angle from the camera's altitude, the
    // sky-view table's (0 without one).
    disc: vec4<f32>,
    // xyz = unit world-space camera forward, w = 1 under an orthographic projection (zero otherwise).
    view_forward: vec4<f32>,
    // The cloud layer's two lanes (`clouds.wgsl`); cloud_look.z = 0 draws no clouds.
    cloud_shape: vec4<f32>,
    cloud_look: vec4<f32>,
    // rgb = the shaded side's radiance, w = pad. The flat layer's shade colour: it tints the band at
    // the horizon, and the volume itself is lit from the sun and the sky instead.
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
    // z = primary steps, w = light steps (the volume only).
    flags: vec4<f32>,
};
@group(2) @binding(0) var<uniform> slab: SlabParams;
@group(2) @binding(1) var slab_coverage: texture_2d<f32>;
@group(2) @binding(2) var slab_detail: texture_3d<f32>;
@group(2) @binding(3) var slab_ambient: texture_2d<f32>;
@group(2) @binding(4) var slab_samp: sampler;

// The layer's depth in cloud scales, standing on the layer's altitude, so the cloud base is the
// plane the ground shadow is cast from.
const VOLUME_THICKNESS: f32 = 3.0;
// One tile of the base shape and of the erosion, in cloud scales. Divisors of CLOUD_PERIOD, so
// neither jumps when the drift offset wraps.
const VOLUME_SHAPE_TILE: f32 = 4.0;
const VOLUME_EROSION_TILE: f32 = 1.0;
// How much of the density the erosion noise takes from a cloud's edges.
const VOLUME_EROSION: f32 = 0.55;
// The base shape noise stretched over [0, 1], and what a sample too coarse for either noise takes.
const VOLUME_SHAPE_LOW: f32 = 0.62;
const VOLUME_SHAPE_GAIN: f32 = 3.0;
const VOLUME_SHAPE_MEAN: f32 = 0.5;
// The least the noise leaves of the profile, so a mass the 2D field covers has no holes right through.
// A stratus sheet is the more even one.
const VOLUME_SHAPE_FLOOR: f32 = 0.25;
const VOLUME_STRATUS_FLOOR: f32 = 0.6;
// A thin sheet is denser, or an overcast would let the sun through as a white glare.
const VOLUME_STRATUS_DENSITY: f32 = 2.0;
const VOLUME_EROSION_MEAN: f32 = 0.5;
// Cloud type from the coverage around a point (broad fields flatten) and from the global cover.
const VOLUME_TYPE_REGIONAL: f32 = 0.7;
const VOLUME_TYPE_GAIN: f32 = 1.3;
// Mips above a sample's own that the regional coverage is read at.
const VOLUME_REGIONAL_LOD: f32 = 4.0;
// Extinction per metre at density 1.
const VOLUME_EXTINCTION: f32 = 0.03;
// Each light step is this many times longer than the last; together they span one thickness.
const VOLUME_LIGHT_GROWTH: f32 = 1.5;
// Schneider's powder darkening, faded out toward the sun; 1 applies it. Off: a sample seen from the
// ground lies too deep from the sun for `1 - exp(-2 depth)` to differ from 1.
const VOLUME_POWDER: f32 = 0.0;
// How much a covered neighbourhood takes from the sky's light low in a cloud.
const VOLUME_OCCLUSION: f32 = 0.5;
// The march ends here however flat the ray.
const VOLUME_MAX_DISTANCE: f32 = 40000.0;
// With the empty-space skip: fine steps per coarse one, and the empty fine samples before the march
// turns coarse again.
const VOLUME_SKIP_STRIDE: u32 = 4u;
const VOLUME_SKIP_EMPTY: u32 = 6u;
// The ground under the layer, for the light it sends back up.
const VOLUME_GROUND_ALBEDO: f32 = 0.25;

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

// Density at a point (x, 1 at the heart of a cumulus), the coverage around it (y) and its height within the cloud the
// weather puts there (z). Exactly 0 outside the layer and where there is no coverage. `erode` reads
// the small noise; without it the sample takes that noise's mean.
fn volume_density(world: vec3<f32>, bottom: f32, top: f32, footprint: f32, erode: bool) -> vec3<f32> {
    let h = (world.y - bottom) / (top - bottom);
    if (h <= 0.0 || h >= 1.0) {
        return vec3<f32>(0.0);
    }
    let shape = sky.cloud_shape;
    let lod = cloud_coverage_lod(slab_coverage, shape, footprint);
    let found = cloud_coverage(slab_coverage, slab_samp, world.xz, shape, sky.cloud_look, lod);
    let cov = found.x;
    if (cov <= 0.0) {
        return vec3<f32>(0.0);
    }
    let regional = cloud_coverage(
        slab_coverage, slab_samp, world.xz, shape, sky.cloud_look, lod + VOLUME_REGIONAL_LOD).x;
    // 0 stratus, 0.5 stratocumulus, 1 cumulus.
    let kind = saturate(
        (1.0 - VOLUME_TYPE_REGIONAL * regional) * (1.0 - shape.w * shape.w) * VOLUME_TYPE_GAIN);
    // A cumulus top climbs with how far inside its mass the point is, and with the mass's breadth, so a
    // small cell does not stand as a spire.
    let ceiling = mix(0.2, 1.0, found.y * mix(0.3, 1.0, saturate(regional * 1.5)));
    let stratus = smoothstep(0.0, 0.04, h) * (1.0 - smoothstep(0.15, 0.25, h));
    let stratocumulus = smoothstep(0.0, 0.07, h) * (1.0 - smoothstep(0.2, 0.45, h));
    let cumulus = smoothstep(0.0, 0.1, h) * (1.0 - smoothstep(ceiling * 0.45, ceiling, h));
    let low_kind = saturate(kind * 2.0);
    let high_kind = saturate(kind * 2.0 - 1.0);
    let profile = mix(mix(stratus, stratocumulus, low_kind), cumulus, high_kind);
    if (profile <= 0.0) {
        return vec3<f32>(0.0, regional, 1.0);
    }
    let height = saturate(h / mix(mix(0.25, 0.45, low_kind), ceiling, high_kind));

    // The noises drift with the field. A footprint coarser than a noise's lattice takes its mean.
    let at = (world - vec3<f32>(shape.x, 0.0, shape.y)) * shape.z;
    var billows = VOLUME_SHAPE_MEAN;
    let keep_shape = 1.0 - smoothstep(0.5, 1.0, footprint * shape.z / VOLUME_SHAPE_TILE * 4.0);
    if (keep_shape > 0.0) {
        let n = textureSampleLevel(slab_detail, slab_samp, at / VOLUME_SHAPE_TILE, 0.0).rgb;
        // Perlin-Worley remapped by its Worley fBm.
        let fbm = n.g * 0.625 + n.b * 0.375;
        let base = (n.r + 1.0 - fbm) / (2.0 - fbm);
        let stretched = saturate((base - VOLUME_SHAPE_LOW) * VOLUME_SHAPE_GAIN);
        billows = mix(VOLUME_SHAPE_MEAN, stretched, keep_shape);
    }
    // `remap(billows * profile, 1 - cov, 1, 0, 1) * cov`.
    let least = mix(VOLUME_STRATUS_FLOOR, VOLUME_SHAPE_FLOOR, low_kind);
    var density = mix(least, 1.0, billows) * profile - (1.0 - cov);
    if (density <= 0.0) {
        return vec3<f32>(0.0, regional, height);
    }

    var detail = VOLUME_EROSION_MEAN;
    let keep = 1.0 - smoothstep(0.5, 1.0, footprint * shape.z / VOLUME_EROSION_TILE * 8.0);
    if (erode && keep > 0.0) {
        let n = textureSampleLevel(slab_detail, slab_samp, at / VOLUME_EROSION_TILE, 0.0).rgb;
        let fbm = saturate((n.g * 0.65 + n.b * 0.35 - 0.25) * 2.5);
        // Wispy at the base, billowy above.
        detail = mix(VOLUME_EROSION_MEAN, mix(fbm, 1.0 - fbm, saturate(h * 4.0)), keep);
    }
    let carve = detail * VOLUME_EROSION;
    density = saturate((density - carve) / (1.0 - carve));
    density *= mix(VOLUME_STRATUS_DENSITY, 1.0, low_kind);
    return vec3<f32>(density, regional, height);
}

// Optical depth from `p` toward the sun: growing steps over one thickness, the erosion read on the
// first half, then one long tap of the coverage alone for the cloud further out.
fn volume_light_depth(p: vec3<f32>, sun_dir: vec3<f32>, bottom: f32, top: f32) -> f32 {
    let steps = u32(slab.flags.w);
    let thickness = top - bottom;
    var step_len = thickness * (VOLUME_LIGHT_GROWTH - 1.0)
        / (pow(VOLUME_LIGHT_GROWTH, f32(steps)) - 1.0);
    var t = 0.0;
    var depth = 0.0;
    for (var i = 0u; i < steps; i++) {
        let at = p + sun_dir * (t + 0.5 * step_len);
        depth += volume_density(at, bottom, top, step_len, i * 2u < steps).x * step_len;
        t += step_len;
        step_len *= VOLUME_LIGHT_GROWTH;
    }
    let far = p + sun_dir * (t + 0.5 * thickness);
    if (far.y > bottom && far.y < top) {
        let lod = cloud_coverage_lod(slab_coverage, sky.cloud_shape, thickness);
        depth += cloud_coverage(
            slab_coverage, slab_samp, far.xz, sky.cloud_shape, sky.cloud_look, lod).x
            * thickness * 0.25;
    }
    return depth * VOLUME_EXTINCTION;
}

// What the volume scatters toward the eye along `dir` (rgb) and the share of the background that
// gets through it (a).
fn march_volume(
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
    let t1 = min(span.y, VOLUME_MAX_DISTANCE);
    if (!(t1 > t0)) {
        return vec4<f32>(0.0, 0.0, 0.0, 1.0);
    }
    let steps = u32(slab.flags.z);
    let dt = (t1 - t0) / f32(steps);
    let mode = u32(slab.flags.y);
    var offset = 0.5;
    if ((mode & 1u) != 0u) {
        offset = cloud_march_jitter(pixel);
    }
    let skip = (mode & 2u) != 0u;

    let has_sun = sky.cloud_sun.w > 0.5;
    let sun_dir = sky.sun_dir.xyz;
    // The sun's irradiance, in both sky modes, so the clouds and the lit ground agree.
    let irradiance = select(vec3<f32>(0.0), sky.cloud_sun.rgb * SKY_GAIN, has_sun);
    let cos_sun = dot(dir, sun_dir);
    let powder_weight = VOLUME_POWDER * saturate(0.5 - 0.5 * cos_sun);
    let middle = 0.5 * (bottom + top);

    // The sky's light on the layer from above, and the ground's from below.
    var above: vec3<f32>;
    var ground_sun = vec3<f32>(0.0);
    if (has_sun) {
        ground_sun = sky.cloud_sun.rgb * max(sun_dir.y, 0.0);
    }
    if (physical) {
        let uv = atmosphere_multiscatter_uv(
            atmosphere_radius(middle), sun_dir.y, vec2<f32>(textureDimensions(slab_ambient)));
        above = irradiance * textureSampleLevel(slab_ambient, slab_samp, uv, 0.0).rgb;
        ground_sun *= atmosphere_sunlight(
            atmosphere_t_lut, atmosphere_samp, atmosphere_radius(0.0), sun_dir.y);
    } else {
        // About the gradient's mean over the upper hemisphere: two thirds of the way from horizon to zenith.
        above = sky_gradient(
            vec3<f32>(0.0, 0.45, 0.0), sky.zenith.rgb, sky.horizon.rgb, sky.ground.rgb);
    }
    // The layer's own shade keeps most of the sun off the ground under a heavy cover.
    ground_sun *= 1.0 - 0.9 * sky.cloud_shape.w;
    let below = VOLUME_GROUND_ALBEDO * (ground_sun + above);

    var scattered = vec3<f32>(0.0);
    var through = 1.0;
    // `i` counts fine steps; `marched` is the first one the fine march has not yet covered.
    var i = 0u;
    var marched = 0u;
    var coarse = skip;
    var empty = 0u;
    for (var n = 0u; n < 2u * steps && i < steps; n++) {
        let t = t0 + (f32(i) + offset) * dt;
        let p = origin + dir * t;
        let footprint = max(dt, t * pixel_angle);
        if (coarse && i + VOLUME_SKIP_STRIDE < steps) {
            let lod = cloud_coverage_lod(slab_coverage, sky.cloud_shape, footprint);
            let cov = cloud_coverage(
                slab_coverage, slab_samp, p.xz, sky.cloud_shape, sky.cloud_look, lod).x;
            if (cov <= 0.0) {
                i += VOLUME_SKIP_STRIDE;
                continue;
            }
            // Back to just after the last empty coarse sample.
            i = max(i - min(i, VOLUME_SKIP_STRIDE - 1u), marched);
            coarse = false;
            empty = 0u;
            continue;
        }
        i += 1u;
        marched = i;
        let found = volume_density(p, bottom, top, footprint, true);
        let density = found.x;
        if (density <= 0.0) {
            empty += 1u;
            coarse = skip && empty >= VOLUME_SKIP_EMPTY;
            continue;
        }
        empty = 0u;
        let h = found.z;
        let open = 1.0 - VOLUME_OCCLUSION * found.y * (1.0 - h);
        var source = above * mix(0.15, 1.0, h) * open + below * (1.0 - h) * 0.5;
        if (has_sun) {
            var sun = irradiance;
            if (physical) {
                sun *= atmosphere_sunlight(
                    atmosphere_t_lut, atmosphere_samp, atmosphere_radius(p.y), sun_dir.y);
            }
            let depth = volume_light_depth(p, sun_dir, bottom, top);
            let powder = mix(1.0, 1.0 - exp(-2.0 * depth), powder_weight);
            source += sun * slab_sun_scatter(cos_sun, depth) * powder;
        }
        // Cloud droplets absorb almost nothing: the source integrated over the step, all of the
        // extinction being scattering.
        let step_t = exp(-density * VOLUME_EXTINCTION * dt);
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
    let world_h = sky.inv_view_proj * vec4<f32>(in.ndc, DEPTH_FAR, 1.0);
    let dir = normalize(view_from_eye(world_h.xyz / world_h.w - sky.cam_pos.xyz, sky.view_forward));
    // The angle a pixel spans. Taken here: derivatives need uniform control flow.
    let pixel_angle = length(fwidth(dir)) * 0.7;
    let far_dir = sky_far_dir(in.ndc, sky.far_inv_view_proj, sky.view_forward);
    let far_pixel_angle = sky_pixel_angle(far_dir);

    let physical = sky.disc.z > 0.5;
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
        var far = sky_far(dir, far_dir, far_pixel_angle);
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

    if (sky.cloud_look.z > 0.5) {
        let thickness = VOLUME_THICKNESS / sky.cloud_shape.z;
        let bottom = sky.cloud_look.y;
        // A camera inside or above the volume draws no clouds, like the flat layer above its plane.
        if (sky.cam_pos.y < bottom && dir.y > 1e-5) {
            let fade = smoothstep(0.03, 0.15, dir.y);
            // Overcast reaches the horizon, as in the flat layer.
            if (sky.cloud_shape.w > 0.0) {
                color = mix(color, sky.cloud_color.rgb, sky.cloud_shape.w * (1.0 - fade));
            }
            if (fade > 0.0) {
                let cloud = march_volume(
                    dir, in.clip.xy, pixel_angle, physical, bottom, bottom + thickness);
                // `color * a + rgb`, faded by `fade`, in the form that adds exactly 0 for a clear ray.
                color += (cloud.rgb - color * (1.0 - cloud.a)) * fade;
            }
        } else if (physical && sky.cam_pos.y < bottom && dir.y <= 1e-5) {
            // Under the atmosphere the band runs on under the horizon, giving way to the ground.
            let ground = atmosphere_ground_share(dir.y, atmosphere_radius(sky.cam_pos.y));
            color = mix(color, sky.cloud_color.rgb, sky.cloud_shape.w * (1.0 - ground));
        }
    }

    return vec4<f32>(color, 1.0);
}
