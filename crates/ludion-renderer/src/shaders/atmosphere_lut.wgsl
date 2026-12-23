// The atmosphere's look-up tables (`snippets/atmosphere.wgsl`). They depend only on the planet's
// constants, so they are computed once: `transmittance` first, then `multiscatter`, which reads it,
// then `ambient`, which reads both. `sky_view` also depends on the sun's height and the altitude
// (`sky_view.rs`).

@group(0) @binding(0) var lut_transmittance_out: texture_storage_2d<rgba16float, write>;
@group(0) @binding(1) var lut_multiscatter_out: texture_storage_2d<rgba16float, write>;
@group(0) @binding(2) var lut_transmittance_in: texture_2d<f32>;
@group(0) @binding(3) var lut_samp: sampler;
@group(0) @binding(4) var lut_multiscatter_in: texture_2d<f32>;
@group(0) @binding(5) var lut_ambient_out: texture_storage_2d<rgba16float, write>;
@group(0) @binding(6) var sky_view_out: texture_storage_2d<rgba16float, write>;

struct SkyViewParams {
    sun_y: f32,
    // The camera's distance from the planet's centre, and the horizon's angle seen from there.
    radius: f32,
    horizon: f32,
    pad: f32,
};
@group(0) @binding(7) var<uniform> sky_view_params: SkyViewParams;

const TRANSMITTANCE_STEPS: u32 = 40u;
const MULTISCATTER_STEPS: u32 = 20u;
// The sphere is sampled on a grid of this many azimuths by this many heights.
const MULTISCATTER_GRID: u32 = 8u;
// The upper hemisphere is sampled on a grid of this many azimuths by this many heights.
const AMBIENT_GRID: u32 = 8u;

@compute @workgroup_size(8, 8, 1)
fn transmittance(@builtin(global_invocation_id) id: vec3<u32>) {
    let size = textureDimensions(lut_transmittance_out);
    if (any(id.xy >= size)) {
        return;
    }
    let params = atmosphere_transmittance_params((vec2<f32>(id.xy) + 0.5) / vec2<f32>(size));
    let r = params.x;
    let mu = params.y;
    let dt = atmosphere_distance_to_top(r, mu) / f32(TRANSMITTANCE_STEPS);
    var depth = vec3<f32>(0.0);
    for (var i = 0u; i < TRANSMITTANCE_STEPS; i++) {
        let t = (f32(i) + 0.5) * dt;
        let here = sqrt(max(r * r + t * t + 2.0 * r * mu * t, 0.0));
        depth += atmosphere_medium(here).extinction * dt;
    }
    textureStore(lut_transmittance_out, id.xy, vec4<f32>(exp(-depth), 1.0));
}

// Hillaire's multiple scattering: the second-order light and the share `f_ms` one more bounce keeps,
// both averaged over the sphere with an isotropic phase, then summed as a geometric series.
@compute @workgroup_size(8, 8, 1)
fn multiscatter(@builtin(global_invocation_id) id: vec3<u32>) {
    let size = textureDimensions(lut_multiscatter_out);
    if (any(id.xy >= size)) {
        return;
    }
    let uv = (vec2<f32>(id.xy) + 0.5) / vec2<f32>(size);
    let params = atmosphere_multiscatter_params(uv, vec2<f32>(size));
    let origin = vec3<f32>(0.0, params.x, 0.0);
    let sun_dir = vec3<f32>(sqrt(max(1.0 - params.y * params.y, 0.0)), params.y, 0.0);
    let isotropic = 1.0 / (4.0 * ATMOSPHERE_PI);
    var second = vec3<f32>(0.0);
    var f_ms = vec3<f32>(0.0);
    for (var j = 0u; j < MULTISCATTER_GRID; j++) {
        let y = 1.0 - 2.0 * (f32(j) + 0.5) / f32(MULTISCATTER_GRID);
        let flat_len = sqrt(max(1.0 - y * y, 0.0));
        for (var i = 0u; i < MULTISCATTER_GRID; i++) {
            let phi = 2.0 * ATMOSPHERE_PI * (f32(i) + 0.5) / f32(MULTISCATTER_GRID);
            let dir = vec3<f32>(flat_len * cos(phi), y, flat_len * sin(phi));
            let dt = atmosphere_ray_length(params.x, y) / f32(MULTISCATTER_STEPS);
            var throughput = vec3<f32>(1.0);
            for (var s = 0u; s < MULTISCATTER_STEPS; s++) {
                let p = origin + dir * ((f32(s) + 0.5) * dt);
                let r = length(p);
                let m = atmosphere_medium(r);
                let scattering = m.rayleigh + vec3<f32>(m.mie);
                let sun = atmosphere_sunlight(lut_transmittance_in, lut_samp, r, dot(p, sun_dir) / r);
                let step_t = exp(-m.extinction * dt);
                let integral = (vec3<f32>(1.0) - step_t) / max(m.extinction, vec3<f32>(1e-9));
                second += throughput * scattering * integral * sun * isotropic;
                f_ms += throughput * scattering * integral;
                throughput *= step_t;
            }
            if (atmosphere_hits_ground(params.x, y)) {
                let ground = origin + dir * atmosphere_ray_length(params.x, y);
                let mu_sun = dot(normalize(ground), sun_dir);
                let sun = atmosphere_sunlight(lut_transmittance_in, lut_samp, ATMOSPHERE_BOTTOM, mu_sun);
                second += throughput * sun * max(mu_sun, 0.0) * ATMOSPHERE_GROUND_ALBEDO / ATMOSPHERE_PI;
            }
        }
    }
    let samples = f32(MULTISCATTER_GRID * MULTISCATTER_GRID);
    let psi = (second / samples) / max(vec3<f32>(1.0) - f_ms / samples, vec3<f32>(1e-3));
    textureStore(lut_multiscatter_out, id.xy, vec4<f32>(psi, 1.0));
}

// The mean sky radiance over the upper hemisphere for a sun of unit irradiance, over the
// multi-scatter table's mapping of (r, mu_sun): what lights a point from above.
@compute @workgroup_size(8, 8, 1)
fn ambient(@builtin(global_invocation_id) id: vec3<u32>) {
    let size = textureDimensions(lut_ambient_out);
    if (any(id.xy >= size)) {
        return;
    }
    let uv = (vec2<f32>(id.xy) + 0.5) / vec2<f32>(size);
    let params = atmosphere_multiscatter_params(uv, vec2<f32>(size));
    let sun_dir = vec3<f32>(sqrt(max(1.0 - params.y * params.y, 0.0)), params.y, 0.0);
    var sum = vec3<f32>(0.0);
    for (var j = 0u; j < AMBIENT_GRID; j++) {
        // Equal steps in height are equal solid angles.
        let y = (f32(j) + 0.5) / f32(AMBIENT_GRID);
        let flat_len = sqrt(max(1.0 - y * y, 0.0));
        for (var i = 0u; i < AMBIENT_GRID; i++) {
            let phi = 2.0 * ATMOSPHERE_PI * (f32(i) + 0.5) / f32(AMBIENT_GRID);
            let dir = vec3<f32>(flat_len * cos(phi), y, flat_len * sin(phi));
            sum += atmosphere_sky(dir, params.x, sun_dir, lut_transmittance_in, lut_multiscatter_in, lut_samp);
        }
    }
    textureStore(lut_ambient_out, id.xy, vec4<f32>(sum / f32(AMBIENT_GRID * AMBIENT_GRID), 1.0));
}

// The air's light for a sun of colour 1 heading +x, over `sky_view_uv`'s mapping, with the night
// weight in alpha. The rows from SKY_VIEW_ROWS are the ground block's.
@compute @workgroup_size(8, 8, 1)
fn sky_view(@builtin(global_invocation_id) id: vec3<u32>) {
    let size = textureDimensions(sky_view_out);
    if (any(id.xy >= size)) {
        return;
    }
    let r = sky_view_params.radius;
    let sun_y = sky_view_params.sun_y;
    let sun_dir = vec3<f32>(sqrt(max(1.0 - sun_y * sun_y, 0.0)), sun_y, 0.0);
    var block = sky_view_block();
    var texel = vec2<f32>(id.xy) + 0.5;
    let ground = f32(id.y) >= SKY_VIEW_ROWS;
    if (ground) {
        block.y = SKY_VIEW_SIZE.y - SKY_VIEW_ROWS;
        texel.y -= SKY_VIEW_ROWS;
    }
    var dir: vec3<f32>;
    // Rows 0 of both blocks are the horizon, held just over and just under it.
    var y = atmosphere_horizon(r);
    var crossed: bool;
    if (ground) {
        dir = sky_view_ground_dir(texel / block, sky_view_params.horizon, block);
        y -= 1e-4;
        crossed = dir.y > y;
    } else {
        dir = sky_view_dir(texel / block, sky_view_params.horizon, block);
        y += 1e-4;
        crossed = dir.y < y;
    }
    if (crossed) {
        let xz = dir.xz * sqrt((1.0 - y * y) / max(dot(dir.xz, dir.xz), 1e-12));
        dir = vec3<f32>(xz.x, y, xz.y);
    }
    let light = SKY_GAIN
        * atmosphere_sky(dir, r, sun_dir, lut_transmittance_in, lut_multiscatter_in, lut_samp);
    textureStore(sky_view_out, id.xy, vec4<f32>(light, atmosphere_night(sun_y)));
}
