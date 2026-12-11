// The pieces of a ray march through a cloud slab, binding-free: the textures and the sampler are
// parameters. Composed after `clouds.wgsl`. `shape` and `look` are the layer's two lanes, `coverage`
// the raw 2D field over one period and `detail` the tileable 3D noise (both from `cloud_bake.wgsl`).
// Lengths are in world units (metres). A `footprint` is the size a sample stands for: the longer of
// the march step and the pixel at that distance. Levels of detail are explicit, because derivatives
// are invalid inside a march. `Plan/volumetric-clouds-and-sky.md`.

// The slab's thickness in cloud scales, centred on the layer's altitude.
const SLAB_THICKNESS: f32 = 1.0;
// One tile of the detail noise, in cloud scales. A divisor of CLOUD_PERIOD, so the detail does not
// jump when the drift offset wraps.
const SLAB_DETAIL_TILE: f32 = 2.0;
// Mean of the detail channels, which a sample too coarse for them takes instead.
const SLAB_DETAIL_LOW_MEAN: f32 = 0.5;
const SLAB_DETAIL_HIGH_MEAN: f32 = 0.5;
// How much of the density the two noise bands carve away.
const SLAB_ERODE_LOW: f32 = 0.6;
const SLAB_ERODE_HIGH: f32 = 0.25;
// The ramp of the raw field over which a cloud's top climbs to the slab's.
const SLAB_DOME_RAMP: f32 = 0.15;
// Extinction per metre at density 1.
const SLAB_EXTINCTION: f32 = 0.04;
const SLAB_PHASE_FORWARD: f32 = 0.8;
const SLAB_PHASE_BACK: f32 = -0.3;
const SLAB_PHASE_BACK_WEIGHT: f32 = 0.3;
const SLAB_LIGHT_STEPS: u32 = 6u;
// The first light step in slab thicknesses; each next one is this many times longer.
const SLAB_LIGHT_FIRST: f32 = 0.03;
const SLAB_LIGHT_GROWTH: f32 = 1.7;
// Wrenninge's octaves: each keeps this share of the energy, extinction and phase asymmetry of the last.
const SLAB_OCTAVES: u32 = 3u;
const SLAB_OCTAVE_ENERGY: f32 = 0.7;
const SLAB_OCTAVE_EXTINCTION: f32 = 0.25;
const SLAB_OCTAVE_PHASE: f32 = 0.5;

// Distances along a ray to where it enters and leaves the layer `bottom..top`; x >= y is a miss.
fn slab_interval(origin: vec3<f32>, dir: vec3<f32>, bottom: f32, top: f32) -> vec2<f32> {
    if (abs(dir.y) < 1e-5) {
        if (origin.y > bottom && origin.y < top) {
            return vec2<f32>(0.0, 1e9);
        }
        return vec2<f32>(0.0);
    }
    let a = (bottom - origin.y) / dir.y;
    let b = (top - origin.y) / dir.y;
    return vec2<f32>(max(min(a, b), 0.0), max(max(a, b), 0.0));
}

// Interleaved gradient noise in [0, 1) over screen pixels, the same in every frame.
fn cloud_march_jitter(pixel: vec2<f32>) -> f32 {
    return fract(52.9829189 * fract(dot(pixel, vec2<f32>(0.06711056, 0.00583715))));
}

// The coverage mip whose texel matches `footprint`.
fn cloud_coverage_lod(coverage: texture_2d<f32>, shape: vec4<f32>, footprint: f32) -> f32 {
    let texel = f32(CLOUD_PERIOD) / (f32(textureDimensions(coverage).x) * shape.z);
    return log2(max(footprint / texel, 1.0));
}

// `cloud_density` read from the baked field (x), and how far inside the mass the point is (y): the
// same threshold over a wider ramp, which the height of a cloud's top follows.
fn cloud_coverage(
    coverage: texture_2d<f32>,
    samp: sampler,
    xz: vec2<f32>,
    shape: vec4<f32>,
    look: vec4<f32>,
    lod: f32,
) -> vec2<f32> {
    let uv = (xz - shape.xy) * shape.z / f32(CLOUD_PERIOD);
    let n = textureSampleLevel(coverage, samp, uv, lod).r;
    let w = max(look.x, 0.02) * 0.5;
    let c = mix(1.0 + w, -w, shape.w);
    return vec2<f32>(smoothstep(c - w, c + w, n), smoothstep(c - w, c + w + SLAB_DOME_RAMP, n));
}

// Density in [0, 1] at a point: the coverage under a rounded base and a top that tapers and rises
// with the coverage, carved by the detail noise. Exactly 0 outside the slab and where there is no
// coverage.
fn slab_density(
    coverage: texture_2d<f32>,
    detail: texture_3d<f32>,
    samp: sampler,
    world: vec3<f32>,
    bottom: f32,
    top: f32,
    shape: vec4<f32>,
    look: vec4<f32>,
    footprint: f32,
) -> f32 {
    let h = (world.y - bottom) / (top - bottom);
    if (h <= 0.0 || h >= 1.0) {
        return 0.0;
    }
    let found = cloud_coverage(
        coverage, samp, world.xz, shape, look, cloud_coverage_lod(coverage, shape, footprint));
    let cov = found.x;
    if (cov <= 0.0) {
        return 0.0;
    }
    let ceiling = mix(0.3, 1.0, found.y);
    let profile = smoothstep(0.0, 0.15, h) * (1.0 - smoothstep(ceiling * 0.4, ceiling, h));
    let base = cov * profile;
    if (base <= 0.0) {
        return 0.0;
    }

    // The detail drifts with the field.
    let uvw = (world - vec3<f32>(shape.x, 0.0, shape.y)) * (shape.z / SLAB_DETAIL_TILE);
    // The footprint in base cells of the low band.
    let cells = footprint * shape.z / SLAB_DETAIL_TILE * 4.0;
    let keep_low = 1.0 - smoothstep(0.5, 1.0, cells);
    let keep_high = 1.0 - smoothstep(0.5, 1.0, cells * 3.0);
    var low = SLAB_DETAIL_LOW_MEAN;
    var high = SLAB_DETAIL_HIGH_MEAN;
    if (keep_low > 0.0) {
        let n = textureSampleLevel(detail, samp, uvw, 0.0).rgb;
        // The noises stretched over their working range.
        let billows = clamp((n.r - 0.55) * 2.8, 0.0, 1.0);
        let wisps = clamp((n.g * 0.65 + n.b * 0.35 - 0.25) * 2.5, 0.0, 1.0);
        low = mix(SLAB_DETAIL_LOW_MEAN, billows, keep_low);
        high = mix(SLAB_DETAIL_HIGH_MEAN, wisps, keep_high);
    }
    // Subtracted rather than remapped, so the inside of a mass has structure too, not only its rim.
    let carved = base - (1.0 - low) * SLAB_ERODE_LOW - (1.0 - high) * SLAB_ERODE_HIGH;
    return clamp(carved / (1.0 - 0.5 * (SLAB_ERODE_LOW + SLAB_ERODE_HIGH)), 0.0, 1.0);
}

// Optical depth from `p` toward the sun: six growing steps, then one long tap of the coverage alone
// for the cloud further out.
fn slab_light_depth(
    coverage: texture_2d<f32>,
    detail: texture_3d<f32>,
    samp: sampler,
    p: vec3<f32>,
    sun_dir: vec3<f32>,
    bottom: f32,
    top: f32,
    shape: vec4<f32>,
    look: vec4<f32>,
) -> f32 {
    let thickness = top - bottom;
    var step_len = SLAB_LIGHT_FIRST * thickness;
    var t = 0.0;
    var depth = 0.0;
    for (var i = 0u; i < SLAB_LIGHT_STEPS; i++) {
        let at = p + sun_dir * (t + 0.5 * step_len);
        depth += slab_density(coverage, detail, samp, at, bottom, top, shape, look, step_len) * step_len;
        t += step_len;
        step_len *= SLAB_LIGHT_GROWTH;
    }
    let far = p + sun_dir * (t + 0.5 * thickness);
    if (far.y > bottom && far.y < top) {
        let lod = cloud_coverage_lod(coverage, shape, thickness);
        depth += cloud_coverage(coverage, samp, far.xz, shape, look, lod).x * thickness * 0.25;
    }
    return depth * SLAB_EXTINCTION;
}

// Henyey-Greenstein, per steradian.
fn cloud_phase_hg(c: f32, g: f32) -> f32 {
    return (1.0 - g * g) / (4.0 * 3.14159265 * pow(max(1.0 + g * g - 2.0 * g * c, 1e-4), 1.5));
}

// Sunlight scattered toward the eye per unit irradiance, at optical depth `depth` from the sun: the
// single scattering plus two flatter, deeper-reaching octaves that stand for the higher orders.
fn slab_sun_scatter(cos_sun: f32, depth: f32) -> f32 {
    var energy = 1.0;
    var extinction = 1.0;
    var spread = 1.0;
    var sum = 0.0;
    for (var o = 0u; o < SLAB_OCTAVES; o++) {
        let phase = mix(
            cloud_phase_hg(cos_sun, SLAB_PHASE_FORWARD * spread),
            cloud_phase_hg(cos_sun, SLAB_PHASE_BACK * spread),
            SLAB_PHASE_BACK_WEIGHT,
        );
        sum += energy * phase * exp(-depth * extinction);
        energy *= SLAB_OCTAVE_ENERGY;
        extinction *= SLAB_OCTAVE_EXTINCTION;
        spread *= SLAB_OCTAVE_PHASE;
    }
    return sum;
}
