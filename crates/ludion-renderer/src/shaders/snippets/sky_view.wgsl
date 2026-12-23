// The sky-view table: the air's light for a sun of colour 1, over the azimuth from the sun and the
// elevation above the horizon, at one altitude. Binding-free: shared by the pass that fills it
// (`atmosphere_lut.wgsl`) and the haze that reads it (`composite.wgsl`). The night weight rides in
// alpha. `horizon` is an angle, `asin(atmosphere_horizon(r))`.

const SKY_VIEW_PI: f32 = 3.14159265358979;

// u: the root of the azimuth from the sun, 0 to PI. v: the root of the elevation above the horizon.
// 0 and 1 sit on the edge texels' centres.
fn sky_view_uv(dir: vec3<f32>, to_sun: vec3<f32>, horizon: f32, size: vec2<f32>) -> vec2<f32> {
    let c = dot(dir.xz, to_sun.xz);
    let s = dir.x * to_sun.z - dir.z * to_sun.x;
    // straight up or down, or a sun overhead: no azimuth
    var azimuth = 0.0;
    if (abs(c) + abs(s) > 1e-9) {
        azimuth = abs(atan2(s, c));
    }
    let up = (asin(clamp(dir.y, -1.0, 1.0)) - horizon) / (0.5 * SKY_VIEW_PI - horizon);
    let unit = sqrt(clamp(vec2<f32>(azimuth / SKY_VIEW_PI, up), vec2<f32>(0.0), vec2<f32>(1.0)));
    return (unit * (size - 1.0) + 0.5) / size;
}

// The direction a texel at `uv` holds, for a sun whose heading is +x.
fn sky_view_dir(uv: vec2<f32>, horizon: f32, size: vec2<f32>) -> vec3<f32> {
    let unit = (uv * size - 0.5) / (size - 1.0);
    let azimuth = unit.x * unit.x * SKY_VIEW_PI;
    let elevation = horizon + unit.y * unit.y * (0.5 * SKY_VIEW_PI - horizon);
    return vec3<f32>(cos(elevation) * cos(azimuth), sin(elevation), cos(elevation) * sin(azimuth));
}

// The haze along `dir`: rgb is the air's light under a sun of colour `sun_rgb`, a the night weight.
// A ray below the horizon takes the horizon's light under its heading, and gives way to the horizon
// at a right angle to the sun, so that straight down has no pinwheel.
fn sky_view_haze(
    table: texture_2d<f32>,
    samp: sampler,
    dir: vec3<f32>,
    to_sun: vec3<f32>,
    horizon: f32,
    sun_rgb: vec3<f32>,
) -> vec4<f32> {
    let size = vec2<f32>(textureDimensions(table));
    // v clamps to the horizon's row
    let ahead = textureSampleLevel(table, samp, sky_view_uv(dir, to_sun, horizon, size), 0.0);
    // u = sqrt(0.5) on that row: the horizon at a right angle to the sun
    let side_uv = (vec2<f32>(sqrt(0.5), 0.0) * (size - 1.0) + 0.5) / size;
    let side = textureSampleLevel(table, samp, side_uv, 0.0);
    let below = smoothstep(0.0, 0.5, sin(horizon) - dir.y);
    return vec4<f32>(mix(ahead.rgb, side.rgb, below) * sun_rgb, ahead.a);
}
