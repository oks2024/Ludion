// The physically based atmosphere (Hillaire 2020, with the Bruneton Earth values), binding-free: the
// textures and the sampler are parameters. `atmosphere_sky` is the air's radiance along a ray, and
// `atmosphere_transmittance` is the sunlight reaching any point, for whatever else has to be lit by
// the same sky (a cloud layer). Lengths are in km and `r` is the distance from the planet's centre.
// `Plan/volumetric-clouds-and-sky.md`.

const ATMOSPHERE_BOTTOM: f32 = 6360.0;
const ATMOSPHERE_TOP: f32 = 6460.0;
const ATMOSPHERE_RAYLEIGH_SCATTERING: vec3<f32> = vec3<f32>(5.802e-3, 13.558e-3, 33.1e-3);
const ATMOSPHERE_RAYLEIGH_HEIGHT: f32 = 8.0;
const ATMOSPHERE_MIE_SCATTERING: f32 = 3.996e-3;
const ATMOSPHERE_MIE_EXTINCTION: f32 = 4.40e-3;
const ATMOSPHERE_MIE_HEIGHT: f32 = 1.2;
const ATMOSPHERE_MIE_G: f32 = 0.8;
// A tent around the centre height, zero at half the width from it.
const ATMOSPHERE_OZONE_ABSORPTION: vec3<f32> = vec3<f32>(0.650e-3, 1.881e-3, 0.085e-3);
const ATMOSPHERE_OZONE_CENTRE: f32 = 25.0;
const ATMOSPHERE_OZONE_WIDTH: f32 = 30.0;
const ATMOSPHERE_GROUND_ALBEDO: f32 = 0.3;
// The sun's angular half-width in radians, over which it sets.
const ATMOSPHERE_SUN_RADIUS: f32 = 0.0047;
const ATMOSPHERE_STEPS: u32 = 32u;
const ATMOSPHERE_PI: f32 = 3.14159265358979;
// The engine's lights have no 1/PI on the diffuse lobe (`mesh.wgsl`), so the sun's colour is the
// radiance of a white surface facing the sun: the sun's irradiance over PI. `atmosphere_sky` is per
// unit irradiance, so the gain that agrees with the lit ground is PI. 1.0 draws the sky PI times too
// dim: a dusk sky under a high sun.
const SKY_GAIN: f32 = 3.14159265;
// The sun's limb darkening: the edge of the disc keeps 1 - this much of the centre's radiance.
const SUN_LIMB_DARKENING: f32 = 0.6;

struct AtmosphereMedium {
    rayleigh: vec3<f32>,
    mie: f32,
    extinction: vec3<f32>,
};

fn atmosphere_medium(r: f32) -> AtmosphereMedium {
    let h = max(r - ATMOSPHERE_BOTTOM, 0.0);
    let rayleigh = ATMOSPHERE_RAYLEIGH_SCATTERING * exp(-h / ATMOSPHERE_RAYLEIGH_HEIGHT);
    let mie_density = exp(-h / ATMOSPHERE_MIE_HEIGHT);
    let ozone = max(1.0 - abs(h - ATMOSPHERE_OZONE_CENTRE) / (0.5 * ATMOSPHERE_OZONE_WIDTH), 0.0);
    var m: AtmosphereMedium;
    m.rayleigh = rayleigh;
    m.mie = ATMOSPHERE_MIE_SCATTERING * mie_density;
    m.extinction = rayleigh + vec3<f32>(ATMOSPHERE_MIE_EXTINCTION * mie_density)
        + ATMOSPHERE_OZONE_ABSORPTION * ozone;
    return m;
}

// The ray-sphere discriminant for a ray from radius `r` with zenith cosine `mu`. The difference of
// squares is factored: `r * r - radius * radius` in f32 is off by kilometres squared at this size.
fn atmosphere_discriminant(r: f32, mu: f32, radius: f32) -> f32 {
    return r * r * mu * mu - (r - radius) * (r + radius);
}

fn atmosphere_hits_ground(r: f32, mu: f32) -> bool {
    return mu < 0.0 && atmosphere_discriminant(r, mu, ATMOSPHERE_BOTTOM) >= 0.0;
}

fn atmosphere_distance_to_top(r: f32, mu: f32) -> f32 {
    return max(-r * mu + sqrt(max(atmosphere_discriminant(r, mu, ATMOSPHERE_TOP), 0.0)), 0.0);
}

// Distance to where the ray leaves the air: the ground or the top.
fn atmosphere_ray_length(r: f32, mu: f32) -> f32 {
    if (atmosphere_hits_ground(r, mu)) {
        let d = sqrt(max(atmosphere_discriminant(r, mu, ATMOSPHERE_BOTTOM), 0.0));
        return max(-r * mu - d, 0.0);
    }
    return atmosphere_distance_to_top(r, mu);
}

// The transmittance LUT's mapping covers the rays that reach the top, from the zenith to the horizon.
fn atmosphere_transmittance_uv(r: f32, mu: f32) -> vec2<f32> {
    let h = sqrt((ATMOSPHERE_TOP - ATMOSPHERE_BOTTOM) * (ATMOSPHERE_TOP + ATMOSPHERE_BOTTOM));
    let rho = sqrt(max((r - ATMOSPHERE_BOTTOM) * (r + ATMOSPHERE_BOTTOM), 0.0));
    let d_min = ATMOSPHERE_TOP - r;
    let d_max = rho + h;
    return vec2<f32>((atmosphere_distance_to_top(r, mu) - d_min) / (d_max - d_min), rho / h);
}

// The inverse of `atmosphere_transmittance_uv`, as (r, mu).
fn atmosphere_transmittance_params(uv: vec2<f32>) -> vec2<f32> {
    let h = sqrt((ATMOSPHERE_TOP - ATMOSPHERE_BOTTOM) * (ATMOSPHERE_TOP + ATMOSPHERE_BOTTOM));
    let rho = h * uv.y;
    let r = sqrt(rho * rho + ATMOSPHERE_BOTTOM * ATMOSPHERE_BOTTOM);
    let d_min = ATMOSPHERE_TOP - r;
    let d = d_min + uv.x * (rho + h - d_min);
    var mu = 1.0;
    if (d > 0.0) {
        mu = clamp((h * h - rho * rho - d * d) / (2.0 * r * d), -1.0, 1.0);
    }
    return vec2<f32>(r, mu);
}

// The multi-scatter LUT's mapping, with 0 and 1 on the edge texels' centres.
fn atmosphere_multiscatter_uv(r: f32, mu_sun: f32, size: vec2<f32>) -> vec2<f32> {
    let unit = clamp(
        vec2<f32>(0.5 * mu_sun + 0.5, (r - ATMOSPHERE_BOTTOM) / (ATMOSPHERE_TOP - ATMOSPHERE_BOTTOM)),
        vec2<f32>(0.0),
        vec2<f32>(1.0),
    );
    return 0.5 / size + unit * (1.0 - 1.0 / size);
}

// The inverse of `atmosphere_multiscatter_uv`, as (r, mu_sun).
fn atmosphere_multiscatter_params(uv: vec2<f32>, size: vec2<f32>) -> vec2<f32> {
    let unit = clamp((uv - 0.5 / size) / (1.0 - 1.0 / size), vec2<f32>(0.0), vec2<f32>(1.0));
    return vec2<f32>(
        ATMOSPHERE_BOTTOM + unit.y * (ATMOSPHERE_TOP - ATMOSPHERE_BOTTOM),
        2.0 * unit.x - 1.0,
    );
}

// The share of light that reaches radius `r` from direction `mu`; zero when the planet is in the way.
fn atmosphere_transmittance(lut: texture_2d<f32>, samp: sampler, r: f32, mu: f32) -> vec3<f32> {
    if (atmosphere_hits_ground(r, mu)) {
        return vec3<f32>(0.0);
    }
    return textureSampleLevel(lut, samp, atmosphere_transmittance_uv(r, mu), 0.0).rgb;
}

// The share of the sun's light that reaches radius `r` with the sun's centre at zenith cosine `mu`:
// `atmosphere_transmittance` for the sun's whole disc, so that it sets over its own width instead of
// cutting off. `air::sunlight` is its CPU twin.
fn atmosphere_sunlight(lut: texture_2d<f32>, samp: sampler, r: f32, mu: f32) -> vec3<f32> {
    let horizon = atmosphere_horizon(r);
    let lit = smoothstep(-ATMOSPHERE_SUN_RADIUS, ATMOSPHERE_SUN_RADIUS, mu - horizon);
    let uv = atmosphere_transmittance_uv(r, max(mu, horizon + 1e-4));
    return textureSampleLevel(lut, samp, uv, 0.0).rgb * lit;
}

fn atmosphere_rayleigh_phase(c: f32) -> f32 {
    return 3.0 / (16.0 * ATMOSPHERE_PI) * (1.0 + c * c);
}

// Cornette-Shanks.
fn atmosphere_mie_phase(c: f32) -> f32 {
    let g = ATMOSPHERE_MIE_G;
    let k = 3.0 / (8.0 * ATMOSPHERE_PI) * (1.0 - g * g) / (2.0 + g * g);
    return k * (1.0 + c * c) / pow(max(1.0 + g * g - 2.0 * g * c, 1e-4), 1.5);
}

// The radiance reaching a camera at radius `cam_r` looking along `dir`, for a sun of unit irradiance
// toward `sun_dir`: the air's in-scattering, plus the planet's lit ground where the ray reaches it.
// The sun's own disc is not part of it.
fn atmosphere_sky(
    dir: vec3<f32>,
    cam_r: f32,
    sun_dir: vec3<f32>,
    t_lut: texture_2d<f32>,
    ms_lut: texture_2d<f32>,
    samp: sampler,
) -> vec3<f32> {
    let r0 = min(cam_r, ATMOSPHERE_TOP - 0.01);
    let origin = vec3<f32>(0.0, r0, 0.0);
    let t_max = atmosphere_ray_length(r0, dir.y);
    let cos_sun = dot(dir, sun_dir);
    let phase_rayleigh = atmosphere_rayleigh_phase(cos_sun);
    let phase_mie = atmosphere_mie_phase(cos_sun);
    let ms_size = vec2<f32>(textureDimensions(ms_lut));
    var radiance = vec3<f32>(0.0);
    var throughput = vec3<f32>(1.0);
    for (var i = 0u; i < ATMOSPHERE_STEPS; i++) {
        // Quadratic steps: short near the camera, where the dense air is.
        let a = f32(i) / f32(ATMOSPHERE_STEPS);
        let b = f32(i + 1u) / f32(ATMOSPHERE_STEPS);
        let t0 = a * a * t_max;
        let dt = b * b * t_max - t0;
        let p = origin + dir * (t0 + 0.3 * dt);
        let r = length(p);
        let mu_sun = dot(p, sun_dir) / r;
        let m = atmosphere_medium(r);
        let sun = atmosphere_sunlight(t_lut, samp, r, mu_sun);
        let psi = textureSampleLevel(ms_lut, samp, atmosphere_multiscatter_uv(r, mu_sun, ms_size), 0.0).rgb;
        let source = sun * (m.rayleigh * phase_rayleigh + vec3<f32>(m.mie * phase_mie))
            + psi * (m.rayleigh + vec3<f32>(m.mie));
        let step_t = exp(-m.extinction * dt);
        // The source integrated analytically over the step.
        radiance += throughput * (source - source * step_t) / max(m.extinction, vec3<f32>(1e-9));
        throughput *= step_t;
    }
    if (atmosphere_hits_ground(r0, dir.y)) {
        let mu_sun = dot(normalize(origin + dir * t_max), sun_dir);
        let sun = atmosphere_sunlight(t_lut, samp, ATMOSPHERE_BOTTOM, mu_sun);
        let psi = textureSampleLevel(
            ms_lut, samp, atmosphere_multiscatter_uv(ATMOSPHERE_BOTTOM, mu_sun, ms_size), 0.0).rgb;
        // Lambert: the direct sun over PI, and the isotropic scattered light times the albedo.
        radiance += throughput * ATMOSPHERE_GROUND_ALBEDO
            * (sun * max(mu_sun, 0.0) / ATMOSPHERE_PI + psi);
    }
    return radiance;
}

// World units are metres and the planet's surface is y = 0.
fn atmosphere_radius(world_y: f32) -> f32 {
    return ATMOSPHERE_BOTTOM + max(world_y, 1.0) * 1e-3;
}

// How far below the horizon the planet's own ground has fully taken over, in dir.y.
const ATMOSPHERE_GROUND_BLEND: f32 = 0.15;

// The zenith cosine of the geometric horizon seen from radius `r`.
fn atmosphere_horizon(r: f32) -> f32 {
    return -sqrt(max((r - ATMOSPHERE_BOTTOM) * (r + ATMOSPHERE_BOTTOM), 0.0)) / r;
}

// How far the planet's own ground has taken over along `dir_y`, seen from radius `r`: 0 at and above
// the horizon, 1 from ATMOSPHERE_GROUND_BLEND below it.
fn atmosphere_ground_share(dir_y: f32, r: f32) -> f32 {
    return smoothstep(0.0, ATMOSPHERE_GROUND_BLEND, atmosphere_horizon(r) - dir_y);
}

// How much of the authored sky shows under the air, for a sun whose direction has this `y`: none with
// the sun up, all of it from about 6 degrees below the horizon.
fn atmosphere_night(sun_y: f32) -> f32 {
    return 1.0 - smoothstep(-0.1, 0.0, sun_y);
}

// The sky background marched along `dir`: the air under a sun of colour `sun_rgb`, without the sun's
// disc. `sun.xyz` is the direction toward it. The IBL bake's sky; the drawn one reads the sky-view
// table (`sky_view.wgsl`), whose two blocks hold the two rays mixed here.
//
// Just under the horizon a ray meets the planet within a few km, and bare lit ground would show between
// the last geometry and the sky. Those rays take the light of the horizon itself and give way to the
// ground over ATMOSPHERE_GROUND_BLEND.
fn atmosphere_background(
    dir: vec3<f32>,
    cam_y: f32,
    sun: vec4<f32>,
    sun_rgb: vec3<f32>,
    t_lut: texture_2d<f32>,
    ms_lut: texture_2d<f32>,
    samp: sampler,
) -> vec3<f32> {
    let cam_r = atmosphere_radius(cam_y);
    let ground = atmosphere_ground_share(dir.y, cam_r);
    var air = vec3<f32>(0.0);
    if (ground < 1.0) {
        var lifted = dir;
        // Raised to just over the horizon with its heading kept. The margin also takes the grazing
        // rays, which rounding would otherwise stop on the ground within a few km.
        let y = atmosphere_horizon(cam_r) + 1e-4;
        if (dir.y < y) {
            let xz = dir.xz * sqrt((1.0 - y * y) / max(dot(dir.xz, dir.xz), 1e-12));
            lifted = vec3<f32>(xz.x, y, xz.y);
        }
        air = atmosphere_sky(lifted, cam_r, sun.xyz, t_lut, ms_lut, samp);
    }
    if (ground > 0.0) {
        air = mix(air, atmosphere_sky(dir, cam_r, sun.xyz, t_lut, ms_lut, samp), ground);
    }
    return sun_rgb * SKY_GAIN * air;
}

// What the sun's disc adds along `dir`, with its limb darkening and the air's transmittance. `sun` is
// (direction toward it, cos of the disc's half-angle) and `disc` is (intensity, 1 = draw).
fn atmosphere_disc(
    dir: vec3<f32>,
    cam_r: f32,
    sun: vec4<f32>,
    sun_rgb: vec3<f32>,
    disc: vec2<f32>,
    t_lut: texture_2d<f32>,
    samp: sampler,
) -> vec3<f32> {
    if (disc.y > 0.5) {
        let cos_ang = dot(dir, sun.xyz);
        let edge = sun.w;
        let soft = edge + (1.0 - edge) * 0.15 + 1e-5;
        let d = smoothstep(edge, soft, cos_ang);
        if (d > 0.0) {
            // (angle from the centre / disc radius) squared, small-angle.
            let r2 = clamp((1.0 - cos_ang) / max(1.0 - edge, 1e-7), 0.0, 1.0);
            let limb = 1.0 - SUN_LIMB_DARKENING * (1.0 - sqrt(1.0 - r2));
            return sun_rgb * disc.x * d * limb * atmosphere_transmittance(t_lut, samp, cam_r, dir.y);
        }
    }
    return vec3<f32>(0.0);
}
