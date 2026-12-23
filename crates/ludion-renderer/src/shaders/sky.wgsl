// Procedural sky background: a fullscreen triangle drawn at far depth inside the scene pass, filling
// only the pixels no mesh wrote (depth compare LessEqual, no depth write). Emitted only when the
// scene carries an `Environment`, so an env-less scene keeps the exact clear-color path.
//
// The gradient is authored (zenith / horizon / ground, linear HDR) — no image asset, no physical
// daylight model. The optional sun/moon disc is drawn here in the background only (its direction
// comes from the scene's sun); it is excluded from the IBL prefilter, so it is not double-counted.
//
// `sky_gradient` comes from `shaders/snippets/sky_gradient.wgsl`, composed ahead of this body: the
// composite's haze in-scatters the same function, so the medium and the background it meets at the
// horizon evaluate one sky, not two spellings of one.
//
// The cloud layer (`shaders/snippets/clouds.wgsl`, composed likewise) is drawn over the gradient and
// the disc when the scene has one. The masses fade out toward the horizon, and the band under them
// takes the cloud colour by the cover. In a gradient scene the haze does not read the layer, so fogged
// ground shows a step at the horizon line (`Plan/cloud-sky.md` decision 6). The layer is background
// only: it is not part of the IBL prefilter.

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
    // rgb = the shaded side's radiance, w = pad.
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

// The share of the sun's radiance the clouds scatter, and the forward lobe's asymmetry.
const CLOUD_SUN_SCATTER: f32 = 0.15;
const CLOUD_G: f32 = 0.6;
// The atmosphere's `ATMOSPHERE_GROUND_ALBEDO`: the planet's ground under a layer is lit by it.
const PLANET_GROUND_ALBEDO: f32 = 0.3;

// Henyey-Greenstein scaled by 4*pi, so isotropic scattering is 1.
fn cloud_hg(c: f32, g: f32) -> f32 {
    return (1.0 - g * g) / pow(max(1.0 + g * g - 2.0 * g * c, 1e-4), 1.5);
}

struct VsOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) ndc: vec2<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) vi: u32) -> VsOut {
    // The standard oversized fullscreen triangle: uv (0,0),(2,0),(0,2) → ndc (-1,-1),(3,-1),(-1,3).
    let uv = vec2<f32>(f32((vi << 1u) & 2u), f32(vi & 2u));
    let ndc = uv * 2.0 - 1.0;
    var out: VsOut;
    // The far plane, so LessEqual fills only cleared (background) pixels.
    out.clip = vec4<f32>(ndc.x, ndc.y, DEPTH_FAR, 1.0);
    out.ndc = ndc;
    return out;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    // Reconstruct the world-space view ray for this pixel from the far-plane NDC point.
    let world_h = sky.inv_view_proj * vec4<f32>(in.ndc, DEPTH_FAR, 1.0);
    let dir = normalize(view_from_eye(world_h.xyz / world_h.w - sky.cam_pos.xyz, sky.view_forward));
    let far_dir = sky_far_dir(in.ndc, sky.far_inv_view_proj, sky.view_forward);
    let pixel_angle = sky_pixel_angle(far_dir);

    var color = sky_gradient(dir, sky.zenith.rgb, sky.horizon.rgb, sky.ground.rgb);

    if (sky_has_far()) {
        var far = sky_far(dir, far_dir, pixel_angle);
        // Under the gradient computed from the air the planet's ground hides the far field.
        if (sky.disc.z < -0.5) {
            far *= smoothstep(-0.002, 0.002, far_dir.y);
        }
        color += far;
    }

    // Optional sun/moon disc: a soft-edged bright cap around the sun direction.
    if (sky.disc.y > 0.5) {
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
        let hit = cloud_plane_xz(sky.cam_pos.xyz, dir, sky.cloud_look.y);
        // The pixel's size on the layer. Taken before the hit branch: derivatives need uniform control flow.
        let footprint = max(fwidth(hit.x), fwidth(hit.y)) * sky.cloud_shape.z;
        if (hit.w > 0.5) {
            let fade = smoothstep(0.03, 0.15, dir.y);
            let density = cloud_density_lod(hit.xy, sky.cloud_shape, sky.cloud_look, footprint);
            let d = density * fade;
            var lit = sky.cloud_color.rgb;
            if (sky.cloud_sun.w > 0.5) {
                // A second tap a quarter of a cloud mass toward the sun: less cloud there, more light.
                // The offset keeps its length at any sun height; a sun straight overhead has no heading.
                let h = length(sky.sun_dir.xz);
                var toward = hit.xy;
                if (h > 1e-4) {
                    toward += sky.sun_dir.xz / h * (0.25 / sky.cloud_shape.z);
                }
                let d_sun = cloud_density_lod(toward, sky.cloud_shape, sky.cloud_look, footprint);
                lit += sky.cloud_sun.rgb * CLOUD_SUN_SCATTER
                    * cloud_hg(dot(dir, sky.sun_dir.xyz), CLOUD_G) * (1.0 - d_sun);
            }
            if (sky.disc.z < -0.5) {
                // Computed from the air: the atmosphere's blend (`sky_atmosphere.wgsl`).
                let band = mix(color, sky.cloud_color.rgb, sky.cloud_shape.w);
                color = mix(band, mix(color, lit, density), fade);
            } else {
                // Overcast reaches the horizon: under the fade the gradient takes the cloud colour
                // by the cover.
                if (sky.cloud_shape.w > 0.0) {
                    color = mix(color, sky.cloud_color.rgb, sky.cloud_shape.w * (1.0 - fade));
                }
                color = mix(color, lit, d);
            }
        }
    }

    // Under the gradient computed from the air the band runs on under the horizon, as the
    // atmosphere's does.
    if (sky.disc.z < -0.5 && sky.cloud_look.z > 0.5 && sky.cam_pos.y < sky.cloud_look.y && dir.y <= 1e-5) {
        let ground = smoothstep(0.0, 0.15, -dir.y);
        color = mix(color, sky.cloud_color.rgb * mix(1.0, PLANET_GROUND_ALBEDO, ground),
            sky.cloud_shape.w * mix(1.0, sky.cloud_look.w, ground));
    }

    return vec4<f32>(color, 1.0);
}
