// The sky background from the physical atmosphere (`snippets/atmosphere.wgsl`): `sky.wgsl`'s
// fullscreen triangle with the authored gradient and disc replaced. Drawn when the atmosphere is the
// sky, which takes a sun (`Plan/volumetric-clouds-and-sky.md`). The gradient is its night floor.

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

@group(1) @binding(0) var atmosphere_t_lut: texture_2d<f32>;
@group(1) @binding(1) var atmosphere_sky_view: texture_2d<f32>;
@group(1) @binding(2) var atmosphere_samp: sampler;

// Copied from `sky.wgsl`: the share of the sun's radiance the clouds scatter, and the forward lobe's
// asymmetry.
const CLOUD_SUN_SCATTER: f32 = 0.15;
const CLOUD_G: f32 = 0.6;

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
    let uv = vec2<f32>(f32((vi << 1u) & 2u), f32(vi & 2u));
    let ndc = uv * 2.0 - 1.0;
    var out: VsOut;
    out.clip = vec4<f32>(ndc.x, ndc.y, DEPTH_FAR, 1.0);
    out.ndc = ndc;
    return out;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let world_h = sky.inv_view_proj * vec4<f32>(in.ndc, DEPTH_FAR, 1.0);
    let dir = normalize(view_from_eye(world_h.xyz / world_h.w - sky.cam_pos.xyz, sky.view_forward));
    let far_dir = sky_far_dir(in.ndc, sky.far_inv_view_proj, sky.view_forward);
    let pixel_angle = sky_pixel_angle(far_dir);

    let cam_r = atmosphere_radius(sky.cam_pos.y);
    let air = sky_view_sky(atmosphere_sky_view, atmosphere_samp, dir, sky.sun_dir.xyz, sky.disc.w,
        atmosphere_ground_share(dir.y, cam_r));
    var color = air.rgb * sky.cloud_sun.rgb
        + sky_gradient(dir, sky.zenith.rgb, sky.horizon.rgb, sky.ground.rgb) * air.a
        + atmosphere_disc(
            dir, cam_r, sky.sun_dir, sky.cloud_sun.rgb, sky.disc.xy, atmosphere_t_lut, atmosphere_samp);

    if (sky_has_far()) {
        var far = sky_far(dir, far_dir, pixel_angle);
        // The air lies in front of the far field.
        far *= atmosphere_transmittance(atmosphere_t_lut, atmosphere_samp,
            atmosphere_radius(sky.cam_pos.y), far_dir.y);
        color += far;
    }

    // The cloud block is copied from `sky.wgsl`.
    if (sky.cloud_look.z > 0.5) {
        let hit = cloud_plane_xz(sky.cam_pos.xyz, dir, sky.cloud_look.y);
        // The pixel's size on the layer. Taken before the hit branch: derivatives need uniform control flow.
        let footprint = max(fwidth(hit.x), fwidth(hit.y)) * sky.cloud_shape.z;
        if (hit.w > 0.5) {
            let fade = smoothstep(0.03, 0.15, dir.y);
            let d = cloud_density_lod(hit.xy, sky.cloud_shape, sky.cloud_look, footprint);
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
                // At the layer's height, so clouds keep the sun a little longer than the ground.
                let through = atmosphere_sunlight(atmosphere_t_lut, atmosphere_samp,
                    atmosphere_radius(sky.cloud_look.y), sky.sun_dir.y);
                lit += sky.cloud_sun.rgb * through * CLOUD_SUN_SCATTER
                    * cloud_hg(dot(dir, sky.sun_dir.xyz), CLOUD_G) * (1.0 - d_sun);
            }
            // Overcast reaches the horizon: the band takes the cloud colour by the cover, and the
            // masses take its place with height. Both stand over the clear sky, so none of it
            // leaks between them.
            let band = mix(color, sky.cloud_color.rgb, sky.cloud_shape.w);
            color = mix(band, mix(color, lit, d), fade);
        }
    }
    // An overcast's band runs on under the horizon. The planet's ground that takes over there is
    // under the layer, so the cloud lights it.
    if (sky.cloud_look.z > 0.5 && sky.cam_pos.y < sky.cloud_look.y && dir.y <= 1e-5) {
        let ground = atmosphere_ground_share(dir.y, atmosphere_radius(sky.cam_pos.y));
        color = mix(color, sky.cloud_color.rgb * mix(1.0, ATMOSPHERE_GROUND_ALBEDO, ground),
            sky.cloud_shape.w * mix(1.0, sky.cloud_look.w, ground));
    }

    return vec4<f32>(color, 1.0);
}
