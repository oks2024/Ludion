// The sky background from the physical atmosphere (`snippets/atmosphere.wgsl`): `sky.wgsl`'s
// fullscreen triangle with the authored gradient and disc replaced. Drawn only under the dev-only
// `LUDION_SPIKE_ATMOSPHERE=1` switch (`Plan/volumetric-clouds-and-sky.md`). A scene without a sun
// keeps the gradient.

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
    // rgb = the shaded side's radiance, w = pad.
    cloud_color: vec4<f32>,
    // rgb = the sun's radiance, w = 1 when the scene has a sun.
    cloud_sun: vec4<f32>,
};
@group(0) @binding(0) var<uniform> sky: Sky;

@group(1) @binding(0) var atmosphere_t_lut: texture_2d<f32>;
@group(1) @binding(1) var atmosphere_ms_lut: texture_2d<f32>;
@group(1) @binding(2) var atmosphere_samp: sampler;

// The engine's lights have no 1/PI on the diffuse lobe (`mesh.wgsl`), so `cloud_sun.rgb` is the
// radiance of a white surface facing the sun: the sun's irradiance over PI. `atmosphere_sky` is per
// unit irradiance, so the gain that agrees with the lit ground is PI. 1.0 draws the sky PI times too
// dim: a dusk sky under a high sun.
const SKY_GAIN: f32 = 3.14159265;
// The sun's limb darkening: the edge of the disc keeps 1 - this much of the centre's radiance.
const SUN_LIMB_DARKENING: f32 = 0.6;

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
    out.clip = vec4<f32>(ndc.x, ndc.y, 1.0, 1.0);
    out.ndc = ndc;
    return out;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let world_h = sky.inv_view_proj * vec4<f32>(in.ndc, 1.0, 1.0);
    let dir = normalize(view_from_eye(world_h.xyz / world_h.w - sky.cam_pos.xyz, sky.view_forward));

    var color: vec3<f32>;
    if (sky.cloud_sun.w > 0.5) {
        // World units are metres and the planet's surface is y = 0.
        let cam_r = ATMOSPHERE_BOTTOM + max(sky.cam_pos.y, 1.0) * 1e-3;
        color = sky.cloud_sun.rgb * SKY_GAIN * atmosphere_sky(
            dir, cam_r, sky.sun_dir.xyz, atmosphere_t_lut, atmosphere_ms_lut, atmosphere_samp);

        if (sky.disc.y > 0.5) {
            let cos_ang = dot(dir, sky.sun_dir.xyz);
            let edge = sky.sun_dir.w;
            let soft = edge + (1.0 - edge) * 0.15 + 1e-5;
            let d = smoothstep(edge, soft, cos_ang);
            if (d > 0.0) {
                // (angle from the centre / disc radius) squared, small-angle.
                let r2 = clamp((1.0 - cos_ang) / max(1.0 - edge, 1e-7), 0.0, 1.0);
                let limb = 1.0 - SUN_LIMB_DARKENING * (1.0 - sqrt(1.0 - r2));
                color += sky.cloud_sun.rgb * sky.disc.x * d * limb
                    * atmosphere_transmittance(atmosphere_t_lut, atmosphere_samp, cam_r, dir.y);
            }
        }
    } else {
        color = sky_gradient(dir, sky.zenith.rgb, sky.horizon.rgb, sky.ground.rgb);
    }

    // The cloud block is copied from `sky.wgsl`.
    if (sky.cloud_look.z > 0.5) {
        let hit = cloud_plane_xz(sky.cam_pos.xyz, dir, sky.cloud_look.y);
        // The pixel's size on the layer. Taken before the hit branch: derivatives need uniform control flow.
        let footprint = max(fwidth(hit.x), fwidth(hit.y)) * sky.cloud_shape.z;
        if (hit.w > 0.5) {
            let fade = smoothstep(0.03, 0.15, dir.y);
            let d = cloud_density_lod(hit.xy, sky.cloud_shape, sky.cloud_look, footprint) * fade;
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
            // Overcast reaches the horizon: under the fade the sky takes the cloud colour by the cover.
            if (sky.cloud_shape.w > 0.0) {
                color = mix(color, sky.cloud_color.rgb, sky.cloud_shape.w * (1.0 - fade));
            }
            color = mix(color, lit, d);
        }
    }

    return vec4<f32>(color, 1.0);
}
