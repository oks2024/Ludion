// The `Environment`'s procedural cloud layer: one stateless density over world xz, on a horizontal
// plane. The sky pass draws it, band-limited to the pixel, and the shafts take it band-limited to
// their sample spacing (`cloud_density_lod`); the sun on a surface calls `cloud_density`. One field,
// so they cannot disagree about where a cloud is.
// `ludion-renderer/src/clouds.rs` holds its CPU twin, statement for statement.
//
// A snippet cannot read a per-shader uniform struct, so the layer arrives as two lanes, packed once on
// the CPU (`CloudData::lanes`):
//   shape = (drift offset x, drift offset z, 1 / scale, cover)
//   look  = (softness, altitude, z, shadow)
// with z = 0 for no layer, 1 for a layer and 2 for a layer under the atmosphere sky.
//
// The lattice repeats every CLOUD_PERIOD cells on the base octave: every octave frequency is an
// integer multiple of it and every offset is a whole number of cells, with no rotation. The CPU wraps
// the drift offset by that period, so the field never jumps and the shader never sees a large number.

const CLOUD_PERIOD: u32 = 256u;
const CLOUD_OCTAVES: u32 = 5u;
const CLOUD_WARP: f32 = 1.5;

// An integer hash, so the lattice is exact on every GPU.
fn cloud_pcg(v: u32) -> u32 {
    let s = v * 747796405u + 2891336453u;
    let w = ((s >> ((s >> 28u) + 4u)) ^ s) * 277803737u;
    return (w >> 22u) ^ w;
}

// The lattice value in [0, 1] at an integer cell of an octave whose period is `period` cells.
fn cloud_lattice(cell: vec2<i32>, period: u32) -> f32 {
    let w = vec2<u32>(cell) & vec2<u32>(period - 1u);
    return f32(cloud_pcg(w.x + cloud_pcg(w.y)) >> 8u) * (1.0 / 16777215.0);
}

// Value noise with a quintic fade.
fn cloud_noise(p: vec2<f32>, period: u32) -> f32 {
    let i = floor(p);
    let f = p - i;
    let u = f * f * f * (f * (f * 6.0 - 15.0) + 10.0);
    let c = vec2<i32>(i);
    let a = cloud_lattice(c, period);
    let b = cloud_lattice(c + vec2<i32>(1, 0), period);
    let d = cloud_lattice(c + vec2<i32>(0, 1), period);
    let e = cloud_lattice(c + vec2<i32>(1, 1), period);
    return mix(mix(a, b, u.x), mix(d, e, u.x), u.y);
}

// Normalized fBm in [0, 1].
fn cloud_fbm(p: vec2<f32>) -> f32 {
    var sum = 0.0;
    var norm = 0.0;
    var amp = 0.5;
    var freq = 1u;
    for (var o = 0u; o < CLOUD_OCTAVES; o = o + 1u) {
        let shift = vec2<f32>(f32(o * 17u), f32(o * 59u));
        sum = sum + amp * cloud_noise(p * f32(freq) + shift, CLOUD_PERIOD * freq);
        norm = norm + amp;
        amp = amp * 0.5;
        freq = freq * 2u;
    }
    return sum / norm;
}

// `cloud_fbm` with the octaves finer than a pixel faded to their mean, `footprint` being the pixel's
// size in base-octave cells: an octave is whole while the pixel is under half its cell, gone once the
// pixel covers it. The branch keeps a footprint of 0 bit-identical to `cloud_fbm`.
fn cloud_fbm_lod(p: vec2<f32>, footprint: f32) -> f32 {
    var sum = 0.0;
    var norm = 0.0;
    var amp = 0.5;
    var freq = 1u;
    for (var o = 0u; o < CLOUD_OCTAVES; o = o + 1u) {
        let shift = vec2<f32>(f32(o * 17u), f32(o * 59u));
        let keep = 1.0 - smoothstep(0.5, 1.0, footprint * f32(freq));
        // A dropped octave is its mean, and its noise is not evaluated.
        var n = 0.5;
        if (keep > 0.0) {
            n = cloud_noise(p * f32(freq) + shift, CLOUD_PERIOD * freq);
            if (keep < 1.0) {
                n = mix(0.5, n, keep);
            }
        }
        sum = sum + amp * n;
        norm = norm + amp;
        amp = amp * 0.5;
        freq = freq * 2u;
    }
    return sum / norm;
}

// Cloud density in [0, 1] at a world xz on the layer: cover 0 is 0 everywhere, cover 1 is 1.
fn cloud_density(xz: vec2<f32>, shape: vec4<f32>, look: vec4<f32>) -> f32 {
    let p = (xz - shape.xy) * shape.z;
    let warp = vec2<f32>(
        cloud_fbm(p + vec2<f32>(37.0, 11.0)),
        cloud_fbm(p + vec2<f32>(5.0, 71.0)),
    );
    let n = clamp(cloud_fbm(p + CLOUD_WARP * warp), 0.0, 1.0);
    let w = max(look.x, 0.02) * 0.5;
    let c = mix(1.0 + w, -w, shape.w);
    return smoothstep(c - w, c + w, n);
}

// `cloud_density` band-limited to samples `footprint` base-octave cells apart, where the finer
// octaves would alias: the sky's grazing pixels, which would shimmer as the clouds drift, and the
// shaft march.
fn cloud_density_lod(xz: vec2<f32>, shape: vec4<f32>, look: vec4<f32>, footprint: f32) -> f32 {
    let p = (xz - shape.xy) * shape.z;
    let warp = vec2<f32>(
        cloud_fbm_lod(p + vec2<f32>(37.0, 11.0), footprint),
        cloud_fbm_lod(p + vec2<f32>(5.0, 71.0), footprint),
    );
    let n = clamp(cloud_fbm_lod(p + CLOUD_WARP * warp, footprint), 0.0, 1.0);
    let w = max(look.x, 0.02) * 0.5;
    let c = mix(1.0 + w, -w, shape.w);
    return smoothstep(c - w, c + w, n);
}

// Where a ray meets the layer's plane: xy = the world xz of the hit, z = the distance along `dir`,
// w = 1 on a hit in front of `origin`, else 0.
fn cloud_plane_xz(origin: vec3<f32>, dir: vec3<f32>, altitude: f32) -> vec4<f32> {
    if (abs(dir.y) < 1e-5) {
        return vec4<f32>(0.0);
    }
    let t = (altitude - origin.y) / dir.y;
    if (!(t > 0.0)) {
        return vec4<f32>(0.0);
    }
    return vec4<f32>(origin.x + dir.x * t, origin.z + dir.z * t, t, 1.0);
}

// The lowest sun the layer shades from, so it still shades a sun that lights from the horizon.
const CLOUD_MIN_SUN_Y: f32 = 1e-3;

// The share of the sun that reaches `p` through the layer, `to_sun` pointing at the sun. Exactly 1
// when the ray misses the plane (`p` is above the layer, or the sun is at or below the horizon) or
// the layer's `shadow` is 0. Under the atmosphere the sun's height is lifted to CLOUD_MIN_SUN_Y, so
// the layer also shades a sun that lights from just under the horizon.
fn cloud_sun_share(p: vec3<f32>, to_sun: vec3<f32>, shape: vec4<f32>, look: vec4<f32>) -> f32 {
    var ray = to_sun;
    if (look.z > 1.5) {
        ray.y = max(to_sun.y, CLOUD_MIN_SUN_Y);
    }
    let hit = cloud_plane_xz(p, ray, look.y);
    if (!(ray.y > 0.0) || hit.w == 0.0) {
        return 1.0;
    }
    return 1.0 - look.w * cloud_density(hit.xy, shape, look);
}

// `cloud_sun_share` band-limited to samples `footprint` base-octave cells apart, for a march that
// would alias on the finer octaves.
fn cloud_sun_share_lod(
    p: vec3<f32>,
    to_sun: vec3<f32>,
    shape: vec4<f32>,
    look: vec4<f32>,
    footprint: f32,
) -> f32 {
    var ray = to_sun;
    if (look.z > 1.5) {
        ray.y = max(to_sun.y, CLOUD_MIN_SUN_Y);
    }
    let hit = cloud_plane_xz(p, ray, look.y);
    if (!(ray.y > 0.0) || hit.w == 0.0) {
        return 1.0;
    }
    return 1.0 - look.w * cloud_density_lod(hit.xy, shape, look, footprint);
}
