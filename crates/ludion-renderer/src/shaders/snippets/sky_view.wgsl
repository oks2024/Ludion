// The sky-view table: the air's light for a sun of colour 1, over the azimuth from the sun and the
// elevation from the horizon, at one altitude. Binding-free: shared by the pass that fills it
// (`atmosphere_lut.wgsl`), the sky that is drawn from it and the haze (`composite.wgsl`). The night
// weight rides in alpha. `horizon` is an angle, `asin(atmosphere_horizon(r))`.
//
// Two blocks share the texture. The first SKY_VIEW_ROWS rows are the sky, from the horizon to the
// zenith; the rest are the rays under the horizon, planet's ground included, from the horizon to
// straight down. Each block's coordinates stay between its own edge texels' centres.

const SKY_VIEW_PI: f32 = 3.14159265358979;
const SKY_VIEW_SIZE: vec2<f32> = vec2<f32>(192.0, 162.0);
const SKY_VIEW_ROWS: f32 = 108.0;

// The azimuth of `dir` from the sun's heading, 0 to PI.
fn sky_view_azimuth(dir: vec3<f32>, to_sun: vec3<f32>) -> f32 {
    let c = dot(dir.xz, to_sun.xz);
    let s = dir.x * to_sun.z - dir.z * to_sun.x;
    // straight up or down, or a sun overhead: no azimuth
    var azimuth = 0.0;
    if (abs(c) + abs(s) > 1e-9) {
        azimuth = abs(atan2(s, c));
    }
    return azimuth;
}

// Within the sky block, of size `size`: u is the root of the azimuth from the sun, v the root of the
// elevation above the horizon. 0 and 1 sit on the edge texels' centres.
fn sky_view_uv(dir: vec3<f32>, to_sun: vec3<f32>, horizon: f32, size: vec2<f32>) -> vec2<f32> {
    let azimuth = sky_view_azimuth(dir, to_sun);
    let up = (asin(clamp(dir.y, -1.0, 1.0)) - horizon) / (0.5 * SKY_VIEW_PI - horizon);
    let unit = sqrt(clamp(vec2<f32>(azimuth / SKY_VIEW_PI, up), vec2<f32>(0.0), vec2<f32>(1.0)));
    return (unit * (size - 1.0) + 0.5) / size;
}

// The direction a sky texel at `uv` holds, for a sun whose heading is +x.
fn sky_view_dir(uv: vec2<f32>, horizon: f32, size: vec2<f32>) -> vec3<f32> {
    let unit = (uv * size - 0.5) / (size - 1.0);
    let azimuth = unit.x * unit.x * SKY_VIEW_PI;
    let elevation = horizon + unit.y * unit.y * (0.5 * SKY_VIEW_PI - horizon);
    return vec3<f32>(cos(elevation) * cos(azimuth), sin(elevation), cos(elevation) * sin(azimuth));
}

// Within the ground block, of size `size`: u as above, v the root of the depth below the horizon,
// from 0 at the horizon to 1 straight down.
fn sky_view_ground_uv(dir: vec3<f32>, to_sun: vec3<f32>, horizon: f32, size: vec2<f32>) -> vec2<f32> {
    let azimuth = sky_view_azimuth(dir, to_sun);
    let down = (horizon - asin(clamp(dir.y, -1.0, 1.0))) / (0.5 * SKY_VIEW_PI + horizon);
    let unit = sqrt(clamp(vec2<f32>(azimuth / SKY_VIEW_PI, down), vec2<f32>(0.0), vec2<f32>(1.0)));
    return (unit * (size - 1.0) + 0.5) / size;
}

// The direction a ground texel at `uv` holds, for a sun whose heading is +x.
fn sky_view_ground_dir(uv: vec2<f32>, horizon: f32, size: vec2<f32>) -> vec3<f32> {
    let unit = (uv * size - 0.5) / (size - 1.0);
    let azimuth = unit.x * unit.x * SKY_VIEW_PI;
    let elevation = horizon - unit.y * unit.y * (0.5 * SKY_VIEW_PI + horizon);
    return vec3<f32>(cos(elevation) * cos(azimuth), sin(elevation), cos(elevation) * sin(azimuth));
}

// The sky block and the ground block in the texture's coordinates.
fn sky_view_block() -> vec2<f32> {
    return vec2<f32>(SKY_VIEW_SIZE.x, SKY_VIEW_ROWS);
}

fn sky_view_in_sky(uv: vec2<f32>) -> vec2<f32> {
    return vec2<f32>(uv.x, uv.y * SKY_VIEW_ROWS / SKY_VIEW_SIZE.y);
}

fn sky_view_in_ground(uv: vec2<f32>) -> vec2<f32> {
    let rows = SKY_VIEW_SIZE.y - SKY_VIEW_ROWS;
    return vec2<f32>(uv.x, (SKY_VIEW_ROWS + uv.y * rows) / SKY_VIEW_SIZE.y);
}

// The drawn sky along `dir` for a sun of colour 1: rgb is the air's light, a the night weight.
// `ground_share` is `atmosphere_ground_share`; under the horizon the sky block clamps to the
// horizon's row, which is the light the ground takes over from.
fn sky_view_sky(
    table: texture_2d<f32>,
    samp: sampler,
    dir: vec3<f32>,
    to_sun: vec3<f32>,
    horizon: f32,
    ground_share: f32,
) -> vec4<f32> {
    let uv = sky_view_in_sky(sky_view_uv(dir, to_sun, horizon, sky_view_block()));
    var sky = textureSampleLevel(table, samp, uv, 0.0);
    if (ground_share > 0.0) {
        let rows = vec2<f32>(SKY_VIEW_SIZE.x, SKY_VIEW_SIZE.y - SKY_VIEW_ROWS);
        let ground = sky_view_in_ground(sky_view_ground_uv(dir, to_sun, horizon, rows));
        sky = vec4<f32>(
            mix(sky.rgb, textureSampleLevel(table, samp, ground, 0.0).rgb, ground_share), sky.a);
    }
    return sky;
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
    let size = sky_view_block();
    // v clamps to the horizon's row
    let ahead = textureSampleLevel(
        table, samp, sky_view_in_sky(sky_view_uv(dir, to_sun, horizon, size)), 0.0);
    // u = sqrt(0.5) on that row: the horizon at a right angle to the sun
    let side_uv = sky_view_in_sky((vec2<f32>(sqrt(0.5), 0.0) * (size - 1.0) + 0.5) / size);
    let side = textureSampleLevel(table, samp, side_uv, 0.0);
    let below = smoothstep(0.0, 0.5, sin(horizon) - dir.y);
    return vec4<f32>(mix(ahead.rgb, side.rgb, below) * sun_rgb, ahead.a);
}
