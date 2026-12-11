// The slab cloud spike's two noise textures (`Plan/volumetric-clouds-and-sky.md`), computed once from
// constants.
//
// `coverage` bakes the 2D field's raw value over one period, one dispatch per mip, band-limited to that
// mip's texel. The drift offset and the `cover`/`softness` remap are applied at lookup.
//
// `detail` bakes a tileable 3D noise: R = Perlin-Worley, G and B = Worley fBm at two and four times
// R's frequency.

@group(0) @binding(0) var cloud_coverage_out: texture_storage_2d<rgba16float, write>;
@group(0) @binding(1) var cloud_detail_out: texture_storage_3d<rgba8unorm, write>;

// R's base lattice, in cells per tile.
const DETAIL_CELLS: u32 = 4u;

@compute @workgroup_size(8, 8, 1)
fn coverage(@builtin(global_invocation_id) id: vec3<u32>) {
    let size = textureDimensions(cloud_coverage_out);
    if (any(id.xy >= size)) {
        return;
    }
    // A texel's width in base-octave cells.
    let footprint = f32(CLOUD_PERIOD) / f32(size.x);
    let p = (vec2<f32>(id.xy) + 0.5) * footprint;
    let warp = vec2<f32>(
        cloud_fbm_lod(p + vec2<f32>(37.0, 11.0), footprint),
        cloud_fbm_lod(p + vec2<f32>(5.0, 71.0), footprint),
    );
    let n = clamp(cloud_fbm_lod(p + CLOUD_WARP * warp, footprint), 0.0, 1.0);
    textureStore(cloud_coverage_out, id.xy, vec4<f32>(n, 0.0, 0.0, 1.0));
}

fn lattice3(cell: vec3<i32>, period: u32) -> u32 {
    // The periods are powers of two.
    let w = vec3<u32>(cell) & vec3<u32>(period - 1u);
    return cloud_pcg(w.x + cloud_pcg(w.y + cloud_pcg(w.z)));
}

fn unit3(h: u32) -> vec3<f32> {
    return vec3<f32>(vec3<u32>(h & 1023u, (h >> 10u) & 1023u, (h >> 20u) & 1023u)) / 1023.0;
}

fn gradient_dot(cell: vec3<i32>, f: vec3<f32>, period: u32) -> f32 {
    let g = unit3(lattice3(cell, period)) * 2.0 - 1.0;
    return dot(normalize(g + vec3<f32>(1e-4)), f);
}

// Perlin noise in about [-1, 1], repeating every `period` cells.
fn perlin(p: vec3<f32>, period: u32) -> f32 {
    let i = floor(p);
    let f = p - i;
    let u = f * f * f * (f * (f * 6.0 - 15.0) + 10.0);
    let c = vec3<i32>(i);
    var corner: array<f32, 8>;
    for (var k = 0u; k < 8u; k++) {
        let o = vec3<i32>(i32(k & 1u), i32((k >> 1u) & 1u), i32(k >> 2u));
        corner[k] = gradient_dot(c + o, f - vec3<f32>(o), period);
    }
    let x0 = mix(corner[0], corner[1], u.x);
    let x1 = mix(corner[2], corner[3], u.x);
    let x2 = mix(corner[4], corner[5], u.x);
    let x3 = mix(corner[6], corner[7], u.x);
    return mix(mix(x0, x1, u.y), mix(x2, x3, u.y), u.z);
}

// Inverted Worley: 1 at a feature point, 0 a cell or more from every one.
fn worley(p: vec3<f32>, period: u32) -> f32 {
    let i = floor(p);
    let f = p - i;
    let c = vec3<i32>(i);
    var nearest = 1.0;
    for (var z = -1; z <= 1; z++) {
        for (var y = -1; y <= 1; y++) {
            for (var x = -1; x <= 1; x++) {
                let o = vec3<i32>(x, y, z);
                let d = vec3<f32>(o) + unit3(lattice3(c + o, period)) - f;
                nearest = min(nearest, dot(d, d));
            }
        }
    }
    return 1.0 - sqrt(nearest);
}

fn worley_fbm(uvw: vec3<f32>, cells: u32) -> f32 {
    return worley(uvw * f32(cells), cells) * 0.625
        + worley(uvw * f32(cells * 2u), cells * 2u) * 0.25
        + worley(uvw * f32(cells * 4u), cells * 4u) * 0.125;
}

@compute @workgroup_size(4, 4, 4)
fn detail(@builtin(global_invocation_id) id: vec3<u32>) {
    let size = textureDimensions(cloud_detail_out);
    if (any(id >= size)) {
        return;
    }
    let uvw = (vec3<f32>(id) + 0.5) / vec3<f32>(size);
    var billow = 0.0;
    var amp = 0.5;
    var cells = DETAIL_CELLS;
    for (var o = 0u; o < 3u; o++) {
        billow += amp * perlin(uvw * f32(cells), cells);
        amp *= 0.5;
        cells *= 2u;
    }
    let p = clamp(billow + 0.5, 0.0, 1.0);
    let w = clamp(worley_fbm(uvw, DETAIL_CELLS), 0.0, 1.0);
    // Perlin lifted onto the Worley billows.
    let perlin_worley = w + p * (1.0 - w);
    let g = worley_fbm(uvw, DETAIL_CELLS * 2u);
    let b = worley_fbm(uvw, DETAIL_CELLS * 4u);
    textureStore(cloud_detail_out, id, vec4<f32>(perlin_worley, g, b, 1.0));
}
