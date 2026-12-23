// The sky's far field: a star field and a nebula, both pure functions of the view direction, so
// they hold still under camera rotation and have no seam or period. Binding-free; composed after
// `clouds.wgsl`, for its hash. The lanes are packed once on the CPU (`star_field_lanes`):
//   stars    = (density, brightness, tint_variation, 0)
//   nebula_a = (first colour, coverage)
//   nebula_b = (second colour, 1 / scale in radians)
//   seed     = (stars' seed, nebula's seed)

// Stars sit in a jittered lattice on the direction with this many cells per unit, so one cell is
// about half a degree.
const STAR_GRID: f32 = 115.0;
// The share of cells that hold a star at density 1.
const STAR_FILL: f32 = 0.3;
// A star's flux is `u^STAR_FALLOFF` of the peak: most are faint, a few bright.
const STAR_FALLOFF: f32 = 6.0;
// A star's Gaussian standard deviation in pixel diagonals (`sky_pixel_angle`), about 0.85 of a
// pixel's side: two pixels across at half brightness, and the same share of flux at any resolution.
const STAR_SIGMA_PX: f32 = 0.6;
// The pixel size, in cells, over which stars give way to their mean glow. Below the first the sum
// is exact: a star further than the neighbouring cells cannot reach the pixel.
const STAR_LOD_FROM: f32 = 0.35;
const STAR_LOD_TO: f32 = 0.7;
// The two ends of the colour ramp, white in the middle.
const STAR_WARM: vec3<f32> = vec3<f32>(1.0, 0.72, 0.48);
const STAR_COOL: vec3<f32> = vec3<f32>(0.72, 0.82, 1.0);

const NEBULA_OCTAVES: u32 = 4u;
// Half the width of the coverage threshold.
const NEBULA_EDGE: f32 = 0.15;

// The far field's unit view ray through an NDC point. `inv` holds no translation, so the ray is the
// same to the bit wherever the eye is; unprojecting and subtracting a distant eye would round away
// more than a star's width. Not divided by `w`: in perspective it is one positive constant, about
// 1 / far, which a distant far plane rounds to zero; an orthographic ray is `view_forward`.
fn sky_far_dir(ndc: vec2<f32>, inv: mat4x4<f32>, view_forward: vec4<f32>) -> vec3<f32> {
    let far_h = inv * vec4<f32>(ndc, DEPTH_FAR, 1.0);
    return normalize(view_from_eye(far_h.xyz, view_forward));
}

// The angle a pixel spans (its diagonal). Built from the derivative vectors' lengths, so it does
// not change as the camera turns. Call in uniform control flow.
fn sky_pixel_angle(dir: vec3<f32>) -> f32 {
    return length(vec2<f32>(length(dpdx(dir)), length(dpdy(dir))));
}

// A hash in [0, 1), advancing `h`.
fn star_draw(h: ptr<function, u32>) -> f32 {
    *h = cloud_pcg(*h);
    return f32(*h >> 8u) * (1.0 / 16777216.0);
}

fn star_tint(u: f32, variation: f32) -> vec3<f32> {
    var ramp = mix(STAR_WARM, vec3<f32>(1.0), u * 2.0);
    if (u > 0.5) {
        ramp = mix(vec3<f32>(1.0), STAR_COOL, u * 2.0 - 1.0);
    }
    return mix(vec3<f32>(1.0), ramp, variation);
}

fn star_light(dir: vec3<f32>, pixel_angle: f32, stars: vec4<f32>, seed: u32) -> vec3<f32> {
    let cells_per_pixel = pixel_angle * STAR_GRID;
    let coarse = smoothstep(STAR_LOD_FROM, STAR_LOD_TO, cells_per_pixel);
    var sum = vec3<f32>(0.0);
    if (coarse < 1.0) {
        let sigma = STAR_SIGMA_PX * pixel_angle;
        let inv_two_sigma2 = 0.5 / max(sigma * sigma, 1e-12);
        let home = vec3<i32>(floor(dir * STAR_GRID));
        let salt = cloud_pcg(seed);
        for (var i = 0; i < 27; i++) {
            let cell = home + vec3<i32>(i % 3, (i / 3) % 3, i / 9) - vec3<i32>(1);
            let c = vec3<u32>(cell);
            var h = cloud_pcg(cloud_pcg(c.x + cloud_pcg(c.y + cloud_pcg(c.z))) ^ salt);
            if (star_draw(&h) >= stars.x * STAR_FILL) {
                continue;
            }
            let jx = star_draw(&h);
            let jy = star_draw(&h);
            let jz = star_draw(&h);
            let q = vec3<f32>(cell) + vec3<f32>(jx, jy, jz);
            // Only the points in a shell one cell thick, so the density is even over the sphere.
            if (abs(length(q) - STAR_GRID) >= 0.5) {
                continue;
            }
            let delta = normalize(q) - dir;
            let flux = stars.y * pow(max(star_draw(&h), 1e-6), STAR_FALLOFF);
            let tint = star_tint(star_draw(&h), stars.z);
            sum += tint * (flux * exp(-dot(delta, delta) * inv_two_sigma2));
        }
    }
    if (coarse > 0.0) {
        // The mean of the sum over the sphere: stars per cell, mean flux, and a Gaussian's area in
        // cells.
        let radius = STAR_SIGMA_PX * cells_per_pixel;
        let mean = stars.x * STAR_FILL * stars.y / (STAR_FALLOFF + 1.0)
            * 6.2831853 * radius * radius;
        let tint = mix(vec3<f32>(1.0), 0.25 * (STAR_WARM + vec3<f32>(2.0) + STAR_COOL), stars.z);
        sum = mix(sum, tint * mean, coarse);
    }
    return sum;
}

fn nebula_lattice(cell: vec3<i32>, salt: u32) -> f32 {
    let c = vec3<u32>(cell);
    return f32(cloud_pcg(c.x + cloud_pcg(c.y + cloud_pcg(c.z + salt))) >> 8u)
        * (1.0 / 16777215.0);
}

// Value noise with a quintic fade.
fn nebula_noise(p: vec3<f32>, salt: u32) -> f32 {
    let i = floor(p);
    let f = p - i;
    let u = f * f * f * (f * (f * 6.0 - 15.0) + 10.0);
    let c = vec3<i32>(i);
    let near = mix(
        mix(nebula_lattice(c, salt), nebula_lattice(c + vec3<i32>(1, 0, 0), salt), u.x),
        mix(nebula_lattice(c + vec3<i32>(0, 1, 0), salt),
            nebula_lattice(c + vec3<i32>(1, 1, 0), salt), u.x),
        u.y);
    let far = mix(
        mix(nebula_lattice(c + vec3<i32>(0, 0, 1), salt),
            nebula_lattice(c + vec3<i32>(1, 0, 1), salt), u.x),
        mix(nebula_lattice(c + vec3<i32>(0, 1, 1), salt),
            nebula_lattice(c + vec3<i32>(1, 1, 1), salt), u.x),
        u.y);
    return mix(near, far, u.z);
}

// Normalized fBm in [0, 1]. `footprint` is the pixel's size in base-octave cells: an octave finer
// than about two pixels fades to its mean.
fn nebula_fbm(p: vec3<f32>, footprint: f32, salt: u32) -> f32 {
    var sum = 0.0;
    var norm = 0.0;
    var amp = 0.5;
    var freq = 1.0;
    for (var o = 0u; o < NEBULA_OCTAVES; o++) {
        let keep = 1.0 - smoothstep(0.5, 1.0, footprint * freq);
        var n = 0.5;
        if (keep > 0.0) {
            let shift = f32(o) * vec3<f32>(17.0, 59.0, 31.0);
            n = mix(0.5, nebula_noise(p * freq + shift, salt), keep);
        }
        sum += amp * n;
        norm += amp;
        amp *= 0.5;
        freq *= 2.0;
    }
    return sum / norm;
}

fn nebula_light(
    dir: vec3<f32>,
    pixel_angle: f32,
    a: vec4<f32>,
    b: vec4<f32>,
    seed: u32,
) -> vec3<f32> {
    let p = dir * b.w;
    let footprint = pixel_angle * b.w;
    let salt = cloud_pcg(seed);
    let threshold = 1.0 - a.w;
    let mask = smoothstep(
        threshold - NEBULA_EDGE, threshold + NEBULA_EDGE, nebula_fbm(p, footprint, salt));
    if (mask <= 0.0) {
        return vec3<f32>(0.0);
    }
    let hue = nebula_fbm(
        p * 2.0 + vec3<f32>(5.2, 1.3, 8.7), footprint * 2.0, cloud_pcg(salt));
    return mix(a.rgb, b.rgb, hue) * mask;
}

// What the far field adds to the sky along `dir`; a layer with nothing to draw is not evaluated.
fn sky_far_light(
    dir: vec3<f32>,
    pixel_angle: f32,
    stars: vec4<f32>,
    nebula_a: vec4<f32>,
    nebula_b: vec4<f32>,
    seed: vec4<u32>,
) -> vec3<f32> {
    var light = vec3<f32>(0.0);
    if (stars.x > 0.0) {
        light += star_light(dir, pixel_angle, stars, seed.x);
    }
    if (nebula_a.w > 0.0) {
        light += nebula_light(dir, pixel_angle, nebula_a, nebula_b, seed.y);
    }
    return light;
}

// The share of the far field the sun/moon disc leaves uncovered along `dir`, the ray the disc is
// drawn on. `sun` is (direction toward it, cos of its half-angle) and `disc` is (intensity, 1 = draw).
fn sky_disc_clear(dir: vec3<f32>, sun: vec4<f32>, disc: vec2<f32>) -> f32 {
    if (disc.y <= 0.5) {
        return 1.0;
    }
    let edge = sun.w;
    let soft = edge + (1.0 - edge) * 0.15 + 1e-5;
    return 1.0 - smoothstep(edge, soft, dot(dir, sun.xyz));
}
