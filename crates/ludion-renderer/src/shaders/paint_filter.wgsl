// The painterly filter, pass 2: an anisotropic Kuwahara filter with polynomial sector weights
// (Kyprianidis, Semmo, Kang, Döllner, "Anisotropic Kuwahara Filtering with Polynomial Weighting
// Functions", 2010). It flattens detail into stroke-like patches that follow the image's edges, from
// one frame and no texture.
//
// Per pixel: smooth `paint_tensor`'s structure tensor, take the edge direction and the anisotropy
// `A` from its eigenvalues, stretch the filter disc into an ellipse along the edge, split the ellipse
// into eight overlapping sectors, and average the sector means weighted by how flat each sector is.
// A sector straddling an edge has a large deviation and drops out, so the edge survives.
//
// The statistics run on the square root of the linear colour, as the tensor does, and the result is
// squared back. No `pow`, `exp` or trigonometry: their last bits differ between backends.
//
// The strength fades in over `near` metres from the camera and is zero on the viewmodel. As the last
// output pass this one owns the grain and the dither `composite` skipped; SMAA or a resample behind
// it owns them instead, and then both run zeroed here and the film weight passes through in alpha.
//
// `VsOut` + `vs_main` come from `shaders/snippets/fullscreen_vs.wgsl`; `BAYER4` from `bayer.wgsl`;
// the sRGB curves from `srgb.wgsl`; the grain and dither from `output_encode.wgsl`;
// `world_from_depth` from `world_from_depth.wgsl`.

struct PaintFilterParams {
    // Clip→world, for the surface's distance from its depth.
    inv_view_proj: mat4x4<f32>,
    cam_pos: vec3<f32>,
    // The filter radius in render-extent pixels, at least 1.
    radius_px: f32,
    // `.xyz` is the unit view direction and `.w` is 1 under an orthographic camera (0 otherwise).
    view_forward: vec4<f32>,
    // The frame's viewmodel depth slice (0 without a viewmodel): a texel below it is never painted.
    viewmodel_slice: f32,
    // `PostProcess.paint`.
    strength: f32,
    // `PostProcess.paint_near`: metres over which the strength fades in; 0 is even strength.
    near: f32,
    // The film grain amplitude (0 off) and its cell as a fraction of the frame height.
    grain: f32,
    grain_size: f32,
    // Nonzero enables the ordered output dither.
    dither: u32,
    // Nonzero folds `grain_tick` (the game tick) into the grain hash.
    grain_animated: u32,
    grain_tick: u32,
    // Nonzero when a later pass owns the grain: the film weight passes through in alpha.
    film_pass: u32,
    pad0: u32,
    pad1: u32,
    pad2: u32,
};

@group(0) @binding(0) var paint_src: texture_2d<f32>;
@group(0) @binding(1) var paint_structure: texture_2d<f32>;
// `Depth32Float` is unfilterable and `paint_samp` filters, so the depth is read by `textureLoad`.
@group(0) @binding(2) var paint_depth: texture_depth_2d;
@group(0) @binding(3) var paint_samp: sampler;
@group(0) @binding(4) var<uniform> paint_params: PaintFilterParams;

// The sector polynomial `max(0, x + zeta - eta·y²)²` on the unit disc. `zeta` is how far the sectors
// overlap at the centre; `eta = (zeta + cos g) / sin² g` puts the zero crossing on the rim at
// g = 3π/16.
const PAINT_ZETA: f32 = 0.33;
const PAINT_ETA: f32 = 3.763;
// Scales a sector's summed deviation before the eighth power: about sqrt(255), so a deviation of a
// few 8-bit steps already counts against a sector.
const PAINT_SIGMA_SCALE: f32 = 16.0;

fn paint_colour(at: vec2<i32>) -> vec3<f32> {
    return clamp(textureLoad(paint_src, at, 0).rgb, vec3<f32>(0.0), vec3<f32>(1.0));
}

// The distance from the lens, as `dof_coc.wgsl` measures it.
fn paint_view_distance(world: vec3<f32>) -> f32 {
    let to_point = world - paint_params.cam_pos;
    if (paint_params.view_forward.w > 0.5) {
        return dot(to_point, paint_params.view_forward.xyz);
    }
    return length(to_point);
}

fn paint_strength(p: vec2<i32>, uv: vec2<f32>) -> f32 {
    let depth = textureLoad(paint_depth, p, 0);
    if (depth < paint_params.viewmodel_slice) {
        return 0.0;
    }
    if (paint_params.near <= 0.0 || depth >= 1.0) {
        return paint_params.strength;
    }
    let world = world_from_depth(uv, depth, paint_params.inv_view_proj);
    return paint_params.strength
        * smoothstep(0.0, paint_params.near, paint_view_distance(world));
}

// The tensor smoothed by a 3x3 grid of bilinear taps at ±1.5 texels.
fn paint_smoothed_tensor(uv: vec2<f32>, texel: vec2<f32>) -> vec3<f32> {
    var sum = vec3<f32>(0.0);
    for (var j = -1; j <= 1; j = j + 1) {
        for (var i = -1; i <= 1; i = i + 1) {
            let at = uv + vec2<f32>(f32(i), f32(j)) * 1.5 * texel;
            sum = sum + textureSampleLevel(paint_structure, paint_samp, at, 0.0).xyz;
        }
    }
    return sum / 9.0;
}

fn paint_kuwahara(p: vec2<i32>, uv: vec2<f32>, texel: vec2<f32>) -> vec3<f32> {
    let g = paint_smoothed_tensor(uv, texel);
    let trace = g.x + g.z;
    let diff = g.x - g.z;
    let root = sqrt(diff * diff + 4.0 * g.y * g.y);
    let major = 0.5 * (trace + root);
    var anisotropy = 0.0;
    if (trace > 1e-8) {
        anisotropy = clamp(root / trace, 0.0, 1.0);
    }
    // The minor eigenvector runs along the edge. Two spellings of it, because either one vanishes on
    // an axis-aligned gradient.
    let first = vec2<f32>(major - g.x, -g.y);
    let second = vec2<f32>(-g.y, major - g.z);
    var along = first;
    if (dot(second, second) > dot(first, first)) {
        along = second;
    }
    if (dot(along, along) > 1e-16) {
        along = normalize(along);
    } else {
        along = vec2<f32>(0.0, 1.0);
    }
    let across = vec2<f32>(-along.y, along.x);

    let radius = paint_params.radius_px;
    let a = radius * clamp(1.0 + anisotropy, 0.1, 2.0);
    let b = radius * clamp(1.0 / (1.0 + anisotropy), 0.1, 2.0);
    let cap = i32(ceil(2.0 * radius));
    let box_x = sqrt(a * a * along.x * along.x + b * b * across.x * across.x);
    let box_y = sqrt(a * a * along.y * along.y + b * b * across.y * across.y);
    let half_x = min(i32(ceil(box_x)), cap);
    let half_y = min(i32(ceil(box_y)), cap);
    let last = vec2<i32>(textureDimensions(paint_src)) - vec2<i32>(1);

    // Per sector: the weighted sum of colour (`.w` the weight) and of colour squared.
    var mean: array<vec4<f32>, 8>;
    var square: array<vec3<f32>, 8>;
    for (var j = -half_y; j <= half_y; j = j + 1) {
        for (var i = -half_x; i <= half_x; i = i + 1) {
            let offset = vec2<f32>(f32(i), f32(j));
            var v = vec2<f32>(dot(offset, along) / a, dot(offset, across) / b);
            let d2 = dot(v, v);
            if (d2 > 1.0) {
                continue;
            }
            // Sectors 0, 2, 4, 6 from the disc's axes, then 1, 3, 5, 7 from the axes turned 45°.
            var weight: array<f32, 8>;
            var total = 0.0;
            for (var turn = 0; turn < 2; turn = turn + 1) {
                let xx = PAINT_ZETA - PAINT_ETA * v.x * v.x;
                let yy = PAINT_ZETA - PAINT_ETA * v.y * v.y;
                var z = vec4<f32>(v.y + xx, -v.x + yy, -v.y + xx, v.x + yy);
                z = max(z, vec4<f32>(0.0));
                z = z * z;
                weight[turn] = z.x;
                weight[turn + 2] = z.y;
                weight[turn + 4] = z.z;
                weight[turn + 6] = z.w;
                total = total + z.x + z.y + z.z + z.w;
                v = vec2<f32>(v.x - v.y, v.x + v.y) * 0.70710678;
            }
            if (total <= 0.0) {
                continue;
            }
            // A radial falloff close to a Gaussian, as a fourth power by squaring.
            let t = 1.0 - 0.2 * d2;
            let falloff = (t * t) * (t * t) / total;
            let at = clamp(p + vec2<i32>(i, j), vec2<i32>(0), last);
            let colour = sqrt(paint_colour(at));
            for (var k = 0; k < 8; k = k + 1) {
                let w = weight[k] * falloff;
                mean[k] = mean[k] + vec4<f32>(colour * w, w);
                square[k] = square[k] + colour * colour * w;
            }
        }
    }

    var sum = vec3<f32>(0.0);
    var sum_weight = 0.0;
    for (var k = 0; k < 8; k = k + 1) {
        if (mean[k].w <= 0.0) {
            continue;
        }
        let m = mean[k].xyz / mean[k].w;
        let deviation = sqrt(abs(square[k] / mean[k].w - m * m));
        let sigma = (deviation.x + deviation.y + deviation.z) * PAINT_SIGMA_SCALE;
        let sigma2 = sigma * sigma;
        let sigma4 = sigma2 * sigma2;
        let w = 1.0 / (1.0 + sigma4 * sigma4);
        sum = sum + m * w;
        sum_weight = sum_weight + w;
    }
    let encoded = sum / sum_weight;
    return encoded * encoded;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let p = vec2<i32>(in.pos.xy);
    let texel = vec2<f32>(1.0) / vec2<f32>(textureDimensions(paint_src));
    let uv = in.pos.xy * texel;
    // The composite's film weight rides the source alpha (1 unless an `OccludedSilhouette` opted out).
    let film = textureLoad(paint_src, p, 0).a;

    var color = paint_colour(p);
    let strength = paint_strength(p, uv);
    if (strength > 0.0) {
        color = mix(color, paint_kuwahara(p, uv, texel), strength);
    }
    if (paint_params.grain != 0.0 || paint_params.dither != 0u) {
        color = encoded_output(
            color,
            in.pos.xy,
            paint_params.grain * film,
            paint_params.grain_size,
            paint_params.dither,
            f32(textureDimensions(paint_src).y),
            paint_params.grain_animated,
            paint_params.grain_tick,
        );
    }
    return vec4<f32>(color, select(1.0, film, paint_params.film_pass != 0u));
}
