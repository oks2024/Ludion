// The painterly filter, pass 2: an anisotropic Kuwahara filter with polynomial sector weights
// (Kyprianidis, Semmo, Kang, Döllner, "Anisotropic Kuwahara Filtering with Polynomial Weighting
// Functions", 2010). It flattens detail into stroke-like patches that follow the image's edges, from
// one frame and no texture.
//
// Per pixel: smooth `paint_tensor`'s structure tensor, take the edge direction and the anisotropy
// `A` from its eigenvalues, stretch the filter disc into an ellipse along the edge, split the ellipse
// into eight overlapping sectors, and average the sector means weighted by how flat each sector is.
// A sector straddling an edge has a large deviation and drops out, so the edge survives. The ellipse is
// read at a fixed set of taps, so the cost does not depend on the radius.
//
// The statistics run on the square root of the linear colour, as the tensor does, and the result is
// squared back. No `pow`, `exp` or trigonometry: their last bits differ between backends.
//
// The strength fades in over `near` metres from the camera and is zero on the viewmodel. As the last
// output pass this one owns the grain and the dither `composite` skipped; SMAA or a resample behind
// it owns them instead, and then both run zeroed here and the film weight passes through in alpha.
//
// At reduced extent (`blend == 0`) it writes the filtered colour at full strength with the source
// alpha, and `paint_blend` does the fade, the grain and the dither.
//
// `VsOut` + `vs_main` come from `shaders/snippets/fullscreen_vs.wgsl`; `BAYER4` from `bayer.wgsl`;
// the sRGB curves from `srgb.wgsl`; the grain and dither from `output_encode.wgsl`;
// `world_from_depth` from `world_from_depth.wgsl`; `paint_strength` from `paint_falloff.wgsl`.

struct PaintFilterParams {
    // Clip→world, for the surface's distance from its depth.
    inv_view_proj: mat4x4<f32>,
    cam_pos: vec3<f32>,
    // The filter radius in target pixels, at least 1.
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
    // Nonzero fades by depth and writes the finished pixel; zero leaves that to `paint_blend`.
    blend: u32,
    pad0: u32,
    pad1: u32,
};

@group(0) @binding(0) var paint_src: texture_2d<f32>;
@group(0) @binding(1) var paint_structure: texture_2d<f32>;
// `Depth32Float` is unfilterable and `paint_samp` filters, so the depth is read by `textureLoad`.
@group(0) @binding(2) var paint_depth: texture_depth_2d;
@group(0) @binding(3) var paint_samp: sampler;
@group(0) @binding(4) var<uniform> paint_params: PaintFilterParams;

// The source of `PAINT_TAPS`' weights, which a test recomputes from them. `zeta` is how far the
// sectors overlap at the centre; `eta = (zeta + cos g) / sin² g` puts the polynomial's zero crossing on
// the rim at g = 3π/16.
const PAINT_ZETA: f32 = 0.33;
const PAINT_ETA: f32 = 3.763;
// Scales a sector's summed deviation before the eighth power: about sqrt(255), so a deviation of a
// few 8-bit steps already counts against a sector.
const PAINT_SIGMA_SCALE: f32 = 16.0;
// The tap set: the centre, then four rings at radius `sqrt((k - 0.5) / 4)` of the unit disc, k = 1..4,
// so each ring tap stands for the same area, with 16 spokes a ring and every other ring turned half a
// spoke. A tap's place `v` is fixed, so its weight in each sector is a constant: the sector polynomial
// `max(0, x + PAINT_ZETA - PAINT_ETA * y²)²`, turned to each of the eight sectors, normalised over
// them and scaled by a radial falloff `(1 - 0.2 |v|²)⁴`. The centre tap weighs 1/8 in every sector.
//
// Both tables are indexed by literals only: a runtime index into a `const` array makes naga's SPIR-V
// copy the whole array into function memory first.
const PAINT_AT: array<vec2<f32>, 64> = array<vec2<f32>, 64>(
    vec2<f32>(0.353553391, 0.00000000),
    vec2<f32>(0.326640741, 0.135299025),
    vec2<f32>(0.250000000, 0.250000000),
    vec2<f32>(0.135299025, 0.326640741),
    vec2<f32>(0.00000000, 0.353553391),
    vec2<f32>(-0.135299025, 0.326640741),
    vec2<f32>(-0.250000000, 0.250000000),
    vec2<f32>(-0.326640741, 0.135299025),
    vec2<f32>(-0.353553391, 0.00000000),
    vec2<f32>(-0.326640741, -0.135299025),
    vec2<f32>(-0.250000000, -0.250000000),
    vec2<f32>(-0.135299025, -0.326640741),
    vec2<f32>(0.00000000, -0.353553391),
    vec2<f32>(0.135299025, -0.326640741),
    vec2<f32>(0.250000000, -0.250000000),
    vec2<f32>(0.326640741, -0.135299025),
    vec2<f32>(0.600605871, 0.119467936),
    vec2<f32>(0.509169072, 0.340215897),
    vec2<f32>(0.340215897, 0.509169072),
    vec2<f32>(0.119467936, 0.600605871),
    vec2<f32>(-0.119467936, 0.600605871),
    vec2<f32>(-0.340215897, 0.509169072),
    vec2<f32>(-0.509169072, 0.340215897),
    vec2<f32>(-0.600605871, 0.119467936),
    vec2<f32>(-0.600605871, -0.119467936),
    vec2<f32>(-0.509169072, -0.340215897),
    vec2<f32>(-0.340215897, -0.509169072),
    vec2<f32>(-0.119467936, -0.600605871),
    vec2<f32>(0.119467936, -0.600605871),
    vec2<f32>(0.340215897, -0.509169072),
    vec2<f32>(0.509169072, -0.340215897),
    vec2<f32>(0.600605871, -0.119467936),
    vec2<f32>(0.790569415, 0.00000000),
    vec2<f32>(0.730390902, 0.302537817),
    vec2<f32>(0.559016994, 0.559016994),
    vec2<f32>(0.302537817, 0.730390902),
    vec2<f32>(0.00000000, 0.790569415),
    vec2<f32>(-0.302537817, 0.730390902),
    vec2<f32>(-0.559016994, 0.559016994),
    vec2<f32>(-0.730390902, 0.302537817),
    vec2<f32>(-0.790569415, 0.00000000),
    vec2<f32>(-0.730390902, -0.302537817),
    vec2<f32>(-0.559016994, -0.559016994),
    vec2<f32>(-0.302537817, -0.730390902),
    vec2<f32>(0.00000000, -0.790569415),
    vec2<f32>(0.302537817, -0.730390902),
    vec2<f32>(0.559016994, -0.559016994),
    vec2<f32>(0.730390902, -0.302537817),
    vec2<f32>(0.917440622, 0.182490286),
    vec2<f32>(0.777768604, 0.519688367),
    vec2<f32>(0.519688367, 0.777768604),
    vec2<f32>(0.182490286, 0.917440622),
    vec2<f32>(-0.182490286, 0.917440622),
    vec2<f32>(-0.519688367, 0.777768604),
    vec2<f32>(-0.777768604, 0.519688367),
    vec2<f32>(-0.917440622, 0.182490286),
    vec2<f32>(-0.917440622, -0.182490286),
    vec2<f32>(-0.777768604, -0.519688367),
    vec2<f32>(-0.519688367, -0.777768604),
    vec2<f32>(-0.182490286, -0.917440622),
    vec2<f32>(0.182490286, -0.917440622),
    vec2<f32>(0.519688367, -0.777768604),
    vec2<f32>(0.777768604, -0.519688367),
    vec2<f32>(0.917440622, -0.182490286),
);
// Per tap, sectors 0..3 then 4..7.
const PAINT_TAPS: array<vec4<f32>, 128> = array<vec4<f32>, 128>(
    vec4<f32>(0.00000000, 0.152395740, 0.00000000, 0.00000000),
    vec4<f32>(0.00000000, 0.00000000, 0.598896410, 0.152395740),
    vec4<f32>(0.00526341466, 0.446580531, 0.00000000, 0.00000000),
    vec4<f32>(0.00000000, 0.00000000, 0.446580531, 0.00526341466),
    vec4<f32>(0.152395740, 0.598896410, 0.00000000, 0.00000000),
    vec4<f32>(0.00000000, 0.00000000, 0.152395740, 0.00000000),
    vec4<f32>(0.446580531, 0.446580531, 0.00000000, 0.00526341466),
    vec4<f32>(0.00000000, 0.00000000, 0.00526341466, 0.00000000),
    vec4<f32>(0.598896410, 0.152395740, 0.00000000, 0.152395740),
    vec4<f32>(0.00000000, 0.00000000, 0.00000000, 0.00000000),
    vec4<f32>(0.446580531, 0.00526341466, 0.00526341466, 0.446580531),
    vec4<f32>(0.00000000, 0.00000000, 0.00000000, 0.00000000),
    vec4<f32>(0.152395740, 0.00000000, 0.152395740, 0.598896410),
    vec4<f32>(0.00000000, 0.00000000, 0.00000000, 0.00000000),
    vec4<f32>(0.00526341466, 0.00000000, 0.446580531, 0.446580531),
    vec4<f32>(0.00000000, 0.00526341466, 0.00000000, 0.00000000),
    vec4<f32>(0.00000000, 0.00000000, 0.598896410, 0.152395740),
    vec4<f32>(0.00000000, 0.152395740, 0.00000000, 0.00000000),
    vec4<f32>(0.00000000, 0.00000000, 0.446580531, 0.00526341466),
    vec4<f32>(0.00526341466, 0.446580531, 0.00000000, 0.00000000),
    vec4<f32>(0.00000000, 0.00000000, 0.152395740, 0.00000000),
    vec4<f32>(0.152395740, 0.598896410, 0.00000000, 0.00000000),
    vec4<f32>(0.00000000, 0.00000000, 0.00526341466, 0.00000000),
    vec4<f32>(0.446580531, 0.446580531, 0.00000000, 0.00526341466),
    vec4<f32>(0.00000000, 0.00000000, 0.00000000, 0.00000000),
    vec4<f32>(0.598896410, 0.152395740, 0.00000000, 0.152395740),
    vec4<f32>(0.00000000, 0.00000000, 0.00000000, 0.00000000),
    vec4<f32>(0.446580531, 0.00526341466, 0.00526341466, 0.446580531),
    vec4<f32>(0.00000000, 0.00000000, 0.00000000, 0.00000000),
    vec4<f32>(0.152395740, 0.00000000, 0.152395740, 0.598896410),
    vec4<f32>(0.00000000, 0.00526341466, 0.00000000, 0.00000000),
    vec4<f32>(0.00526341466, 0.00000000, 0.446580531, 0.446580531),
    vec4<f32>(0.00000000, 0.127982506, 0.00000000, 0.00000000),
    vec4<f32>(0.00000000, 0.00000000, 0.604111634, 0.00000000),
    vec4<f32>(0.00000000, 0.604111634, 0.00000000, 0.00000000),
    vec4<f32>(0.00000000, 0.00000000, 0.127982506, 0.00000000),
    vec4<f32>(0.127982506, 0.604111634, 0.00000000, 0.00000000),
    vec4<f32>(0.00000000, 0.00000000, 0.00000000, 0.00000000),
    vec4<f32>(0.604111634, 0.127982506, 0.00000000, 0.00000000),
    vec4<f32>(0.00000000, 0.00000000, 0.00000000, 0.00000000),
    vec4<f32>(0.604111634, 0.00000000, 0.00000000, 0.127982506),
    vec4<f32>(0.00000000, 0.00000000, 0.00000000, 0.00000000),
    vec4<f32>(0.127982506, 0.00000000, 0.00000000, 0.604111634),
    vec4<f32>(0.00000000, 0.00000000, 0.00000000, 0.00000000),
    vec4<f32>(0.00000000, 0.00000000, 0.127982506, 0.604111634),
    vec4<f32>(0.00000000, 0.00000000, 0.00000000, 0.00000000),
    vec4<f32>(0.00000000, 0.00000000, 0.604111634, 0.127982506),
    vec4<f32>(0.00000000, 0.00000000, 0.00000000, 0.00000000),
    vec4<f32>(0.00000000, 0.00000000, 0.604111634, 0.00000000),
    vec4<f32>(0.00000000, 0.127982506, 0.00000000, 0.00000000),
    vec4<f32>(0.00000000, 0.00000000, 0.127982506, 0.00000000),
    vec4<f32>(0.00000000, 0.604111634, 0.00000000, 0.00000000),
    vec4<f32>(0.00000000, 0.00000000, 0.00000000, 0.00000000),
    vec4<f32>(0.127982506, 0.604111634, 0.00000000, 0.00000000),
    vec4<f32>(0.00000000, 0.00000000, 0.00000000, 0.00000000),
    vec4<f32>(0.604111634, 0.127982506, 0.00000000, 0.00000000),
    vec4<f32>(0.00000000, 0.00000000, 0.00000000, 0.00000000),
    vec4<f32>(0.604111634, 0.00000000, 0.00000000, 0.127982506),
    vec4<f32>(0.00000000, 0.00000000, 0.00000000, 0.00000000),
    vec4<f32>(0.127982506, 0.00000000, 0.00000000, 0.604111634),
    vec4<f32>(0.00000000, 0.00000000, 0.00000000, 0.00000000),
    vec4<f32>(0.00000000, 0.00000000, 0.127982506, 0.604111634),
    vec4<f32>(0.00000000, 0.00000000, 0.00000000, 0.00000000),
    vec4<f32>(0.00000000, 0.00000000, 0.604111634, 0.127982506),
    vec4<f32>(0.00000000, 0.00000000, 0.00000000, 0.00000000),
    vec4<f32>(0.00000000, 0.00000000, 0.586181641, 0.00000000),
    vec4<f32>(0.00000000, 0.293090820, 0.00000000, 0.00000000),
    vec4<f32>(0.00000000, 0.00000000, 0.293090820, 0.00000000),
    vec4<f32>(0.00000000, 0.586181641, 0.00000000, 0.00000000),
    vec4<f32>(0.00000000, 0.00000000, 0.00000000, 0.00000000),
    vec4<f32>(0.293090820, 0.293090820, 0.00000000, 0.00000000),
    vec4<f32>(0.00000000, 0.00000000, 0.00000000, 0.00000000),
    vec4<f32>(0.586181641, 0.00000000, 0.00000000, 0.00000000),
    vec4<f32>(0.00000000, 0.00000000, 0.00000000, 0.00000000),
    vec4<f32>(0.293090820, 0.00000000, 0.00000000, 0.293090820),
    vec4<f32>(0.00000000, 0.00000000, 0.00000000, 0.00000000),
    vec4<f32>(0.00000000, 0.00000000, 0.00000000, 0.586181641),
    vec4<f32>(0.00000000, 0.00000000, 0.00000000, 0.00000000),
    vec4<f32>(0.00000000, 0.00000000, 0.293090820, 0.293090820),
    vec4<f32>(0.00000000, 0.00000000, 0.00000000, 0.00000000),
    vec4<f32>(0.00000000, 0.00000000, 0.586181641, 0.00000000),
    vec4<f32>(0.00000000, 0.00000000, 0.00000000, 0.00000000),
    vec4<f32>(0.00000000, 0.00000000, 0.293090820, 0.00000000),
    vec4<f32>(0.00000000, 0.293090820, 0.00000000, 0.00000000),
    vec4<f32>(0.00000000, 0.00000000, 0.00000000, 0.00000000),
    vec4<f32>(0.00000000, 0.586181641, 0.00000000, 0.00000000),
    vec4<f32>(0.00000000, 0.00000000, 0.00000000, 0.00000000),
    vec4<f32>(0.293090820, 0.293090820, 0.00000000, 0.00000000),
    vec4<f32>(0.00000000, 0.00000000, 0.00000000, 0.00000000),
    vec4<f32>(0.586181641, 0.00000000, 0.00000000, 0.00000000),
    vec4<f32>(0.00000000, 0.00000000, 0.00000000, 0.00000000),
    vec4<f32>(0.293090820, 0.00000000, 0.00000000, 0.293090820),
    vec4<f32>(0.00000000, 0.00000000, 0.00000000, 0.00000000),
    vec4<f32>(0.00000000, 0.00000000, 0.00000000, 0.586181641),
    vec4<f32>(0.00000000, 0.00000000, 0.00000000, 0.00000000),
    vec4<f32>(0.00000000, 0.00000000, 0.293090820, 0.293090820),
    vec4<f32>(0.00000000, 0.00305802543, 0.00000000, 0.00000000),
    vec4<f32>(0.00000000, 0.00000000, 0.460192365, 0.00000000),
    vec4<f32>(0.00000000, 0.460192365, 0.00000000, 0.00000000),
    vec4<f32>(0.00000000, 0.00000000, 0.00305802543, 0.00000000),
    vec4<f32>(0.00305802543, 0.460192365, 0.00000000, 0.00000000),
    vec4<f32>(0.00000000, 0.00000000, 0.00000000, 0.00000000),
    vec4<f32>(0.460192365, 0.00305802543, 0.00000000, 0.00000000),
    vec4<f32>(0.00000000, 0.00000000, 0.00000000, 0.00000000),
    vec4<f32>(0.460192365, 0.00000000, 0.00000000, 0.00305802543),
    vec4<f32>(0.00000000, 0.00000000, 0.00000000, 0.00000000),
    vec4<f32>(0.00305802543, 0.00000000, 0.00000000, 0.460192365),
    vec4<f32>(0.00000000, 0.00000000, 0.00000000, 0.00000000),
    vec4<f32>(0.00000000, 0.00000000, 0.00305802543, 0.460192365),
    vec4<f32>(0.00000000, 0.00000000, 0.00000000, 0.00000000),
    vec4<f32>(0.00000000, 0.00000000, 0.460192365, 0.00305802543),
    vec4<f32>(0.00000000, 0.00000000, 0.00000000, 0.00000000),
    vec4<f32>(0.00000000, 0.00000000, 0.460192365, 0.00000000),
    vec4<f32>(0.00000000, 0.00305802543, 0.00000000, 0.00000000),
    vec4<f32>(0.00000000, 0.00000000, 0.00305802543, 0.00000000),
    vec4<f32>(0.00000000, 0.460192365, 0.00000000, 0.00000000),
    vec4<f32>(0.00000000, 0.00000000, 0.00000000, 0.00000000),
    vec4<f32>(0.00305802543, 0.460192365, 0.00000000, 0.00000000),
    vec4<f32>(0.00000000, 0.00000000, 0.00000000, 0.00000000),
    vec4<f32>(0.460192365, 0.00305802543, 0.00000000, 0.00000000),
    vec4<f32>(0.00000000, 0.00000000, 0.00000000, 0.00000000),
    vec4<f32>(0.460192365, 0.00000000, 0.00000000, 0.00305802543),
    vec4<f32>(0.00000000, 0.00000000, 0.00000000, 0.00000000),
    vec4<f32>(0.00305802543, 0.00000000, 0.00000000, 0.460192365),
    vec4<f32>(0.00000000, 0.00000000, 0.00000000, 0.00000000),
    vec4<f32>(0.00000000, 0.00000000, 0.00305802543, 0.460192365),
    vec4<f32>(0.00000000, 0.00000000, 0.00000000, 0.00000000),
    vec4<f32>(0.00000000, 0.00000000, 0.460192365, 0.00305802543),
);

fn paint_colour(at: vec2<i32>) -> vec3<f32> {
    return clamp(textureLoad(paint_src, at, 0).rgb, vec3<f32>(0.0), vec3<f32>(1.0));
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

// The eight sectors as the lanes of two `vec4`s, `lo` for 0..3 and `hi` for 4..7, so they stay in
// registers: per half the weighted sum of colour, of the weight and of colour squared.
struct PaintHalf {
    r: vec4<f32>,
    g: vec4<f32>,
    b: vec4<f32>,
    w: vec4<f32>,
    rr: vec4<f32>,
    gg: vec4<f32>,
    bb: vec4<f32>,
}

fn paint_add(sum: ptr<function, PaintHalf>, weight: vec4<f32>, colour: vec3<f32>) {
    let square = colour * colour;
    (*sum).r += weight * colour.r;
    (*sum).g += weight * colour.g;
    (*sum).b += weight * colour.b;
    (*sum).w += weight;
    (*sum).rr += weight * square.r;
    (*sum).gg += weight * square.g;
    (*sum).bb += weight * square.b;
}

// One ring tap at `v` of the unit disc, the ellipse's half axes given in texture coordinates.
fn paint_tap(
    lo: ptr<function, PaintHalf>,
    hi: ptr<function, PaintHalf>,
    uv: vec2<f32>,
    major_axis: vec2<f32>,
    minor_axis: vec2<f32>,
    v: vec2<f32>,
    weight_lo: vec4<f32>,
    weight_hi: vec4<f32>,
) {
    // Bilinear, so each tap also prefilters the gap to its neighbours.
    let at = uv + major_axis * v.x + minor_axis * v.y;
    let texel_colour = textureSampleLevel(paint_src, paint_samp, at, 0.0).rgb;
    let colour = sqrt(clamp(texel_colour, vec3<f32>(0.0), vec3<f32>(1.0)));
    paint_add(lo, weight_lo, colour);
    paint_add(hi, weight_hi, colour);
}

// A half's four sector means weighted by flatness: `.rgb` their sum, `.a` the weights' sum. The centre
// tap gives every sector a weight, so none divides by zero.
fn paint_flattest(sum: PaintHalf) -> vec4<f32> {
    let r = sum.r / sum.w;
    let g = sum.g / sum.w;
    let b = sum.b / sum.w;
    let deviation = sqrt(abs(sum.rr / sum.w - r * r)) + sqrt(abs(sum.gg / sum.w - g * g))
        + sqrt(abs(sum.bb / sum.w - b * b));
    let sigma = deviation * PAINT_SIGMA_SCALE;
    let sigma2 = sigma * sigma;
    let sigma4 = sigma2 * sigma2;
    let w = vec4<f32>(1.0) / (vec4<f32>(1.0) + sigma4 * sigma4);
    return vec4<f32>(dot(r, w), dot(g, w), dot(b, w), dot(w, vec4<f32>(1.0)));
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
    let major_axis = along * a * texel;
    let minor_axis = across * b * texel;

    // The centre tap belongs to all eight sectors equally.
    let centre = sqrt(paint_colour(p));
    let share = vec4<f32>(0.125);
    var lo: PaintHalf;
    paint_add(&lo, share, centre);
    var hi = lo;
    // Unrolled with literal indices: naga's SPIR-V backend copies a whole `const` array into function
    // memory on every runtime index.
    paint_tap(&lo, &hi, uv, major_axis, minor_axis, PAINT_AT[0], PAINT_TAPS[0], PAINT_TAPS[1]);
    paint_tap(&lo, &hi, uv, major_axis, minor_axis, PAINT_AT[1], PAINT_TAPS[2], PAINT_TAPS[3]);
    paint_tap(&lo, &hi, uv, major_axis, minor_axis, PAINT_AT[2], PAINT_TAPS[4], PAINT_TAPS[5]);
    paint_tap(&lo, &hi, uv, major_axis, minor_axis, PAINT_AT[3], PAINT_TAPS[6], PAINT_TAPS[7]);
    paint_tap(&lo, &hi, uv, major_axis, minor_axis, PAINT_AT[4], PAINT_TAPS[8], PAINT_TAPS[9]);
    paint_tap(&lo, &hi, uv, major_axis, minor_axis, PAINT_AT[5], PAINT_TAPS[10], PAINT_TAPS[11]);
    paint_tap(&lo, &hi, uv, major_axis, minor_axis, PAINT_AT[6], PAINT_TAPS[12], PAINT_TAPS[13]);
    paint_tap(&lo, &hi, uv, major_axis, minor_axis, PAINT_AT[7], PAINT_TAPS[14], PAINT_TAPS[15]);
    paint_tap(&lo, &hi, uv, major_axis, minor_axis, PAINT_AT[8], PAINT_TAPS[16], PAINT_TAPS[17]);
    paint_tap(&lo, &hi, uv, major_axis, minor_axis, PAINT_AT[9], PAINT_TAPS[18], PAINT_TAPS[19]);
    paint_tap(&lo, &hi, uv, major_axis, minor_axis, PAINT_AT[10], PAINT_TAPS[20], PAINT_TAPS[21]);
    paint_tap(&lo, &hi, uv, major_axis, minor_axis, PAINT_AT[11], PAINT_TAPS[22], PAINT_TAPS[23]);
    paint_tap(&lo, &hi, uv, major_axis, minor_axis, PAINT_AT[12], PAINT_TAPS[24], PAINT_TAPS[25]);
    paint_tap(&lo, &hi, uv, major_axis, minor_axis, PAINT_AT[13], PAINT_TAPS[26], PAINT_TAPS[27]);
    paint_tap(&lo, &hi, uv, major_axis, minor_axis, PAINT_AT[14], PAINT_TAPS[28], PAINT_TAPS[29]);
    paint_tap(&lo, &hi, uv, major_axis, minor_axis, PAINT_AT[15], PAINT_TAPS[30], PAINT_TAPS[31]);
    paint_tap(&lo, &hi, uv, major_axis, minor_axis, PAINT_AT[16], PAINT_TAPS[32], PAINT_TAPS[33]);
    paint_tap(&lo, &hi, uv, major_axis, minor_axis, PAINT_AT[17], PAINT_TAPS[34], PAINT_TAPS[35]);
    paint_tap(&lo, &hi, uv, major_axis, minor_axis, PAINT_AT[18], PAINT_TAPS[36], PAINT_TAPS[37]);
    paint_tap(&lo, &hi, uv, major_axis, minor_axis, PAINT_AT[19], PAINT_TAPS[38], PAINT_TAPS[39]);
    paint_tap(&lo, &hi, uv, major_axis, minor_axis, PAINT_AT[20], PAINT_TAPS[40], PAINT_TAPS[41]);
    paint_tap(&lo, &hi, uv, major_axis, minor_axis, PAINT_AT[21], PAINT_TAPS[42], PAINT_TAPS[43]);
    paint_tap(&lo, &hi, uv, major_axis, minor_axis, PAINT_AT[22], PAINT_TAPS[44], PAINT_TAPS[45]);
    paint_tap(&lo, &hi, uv, major_axis, minor_axis, PAINT_AT[23], PAINT_TAPS[46], PAINT_TAPS[47]);
    paint_tap(&lo, &hi, uv, major_axis, minor_axis, PAINT_AT[24], PAINT_TAPS[48], PAINT_TAPS[49]);
    paint_tap(&lo, &hi, uv, major_axis, minor_axis, PAINT_AT[25], PAINT_TAPS[50], PAINT_TAPS[51]);
    paint_tap(&lo, &hi, uv, major_axis, minor_axis, PAINT_AT[26], PAINT_TAPS[52], PAINT_TAPS[53]);
    paint_tap(&lo, &hi, uv, major_axis, minor_axis, PAINT_AT[27], PAINT_TAPS[54], PAINT_TAPS[55]);
    paint_tap(&lo, &hi, uv, major_axis, minor_axis, PAINT_AT[28], PAINT_TAPS[56], PAINT_TAPS[57]);
    paint_tap(&lo, &hi, uv, major_axis, minor_axis, PAINT_AT[29], PAINT_TAPS[58], PAINT_TAPS[59]);
    paint_tap(&lo, &hi, uv, major_axis, minor_axis, PAINT_AT[30], PAINT_TAPS[60], PAINT_TAPS[61]);
    paint_tap(&lo, &hi, uv, major_axis, minor_axis, PAINT_AT[31], PAINT_TAPS[62], PAINT_TAPS[63]);
    paint_tap(&lo, &hi, uv, major_axis, minor_axis, PAINT_AT[32], PAINT_TAPS[64], PAINT_TAPS[65]);
    paint_tap(&lo, &hi, uv, major_axis, minor_axis, PAINT_AT[33], PAINT_TAPS[66], PAINT_TAPS[67]);
    paint_tap(&lo, &hi, uv, major_axis, minor_axis, PAINT_AT[34], PAINT_TAPS[68], PAINT_TAPS[69]);
    paint_tap(&lo, &hi, uv, major_axis, minor_axis, PAINT_AT[35], PAINT_TAPS[70], PAINT_TAPS[71]);
    paint_tap(&lo, &hi, uv, major_axis, minor_axis, PAINT_AT[36], PAINT_TAPS[72], PAINT_TAPS[73]);
    paint_tap(&lo, &hi, uv, major_axis, minor_axis, PAINT_AT[37], PAINT_TAPS[74], PAINT_TAPS[75]);
    paint_tap(&lo, &hi, uv, major_axis, minor_axis, PAINT_AT[38], PAINT_TAPS[76], PAINT_TAPS[77]);
    paint_tap(&lo, &hi, uv, major_axis, minor_axis, PAINT_AT[39], PAINT_TAPS[78], PAINT_TAPS[79]);
    paint_tap(&lo, &hi, uv, major_axis, minor_axis, PAINT_AT[40], PAINT_TAPS[80], PAINT_TAPS[81]);
    paint_tap(&lo, &hi, uv, major_axis, minor_axis, PAINT_AT[41], PAINT_TAPS[82], PAINT_TAPS[83]);
    paint_tap(&lo, &hi, uv, major_axis, minor_axis, PAINT_AT[42], PAINT_TAPS[84], PAINT_TAPS[85]);
    paint_tap(&lo, &hi, uv, major_axis, minor_axis, PAINT_AT[43], PAINT_TAPS[86], PAINT_TAPS[87]);
    paint_tap(&lo, &hi, uv, major_axis, minor_axis, PAINT_AT[44], PAINT_TAPS[88], PAINT_TAPS[89]);
    paint_tap(&lo, &hi, uv, major_axis, minor_axis, PAINT_AT[45], PAINT_TAPS[90], PAINT_TAPS[91]);
    paint_tap(&lo, &hi, uv, major_axis, minor_axis, PAINT_AT[46], PAINT_TAPS[92], PAINT_TAPS[93]);
    paint_tap(&lo, &hi, uv, major_axis, minor_axis, PAINT_AT[47], PAINT_TAPS[94], PAINT_TAPS[95]);
    paint_tap(&lo, &hi, uv, major_axis, minor_axis, PAINT_AT[48], PAINT_TAPS[96], PAINT_TAPS[97]);
    paint_tap(&lo, &hi, uv, major_axis, minor_axis, PAINT_AT[49], PAINT_TAPS[98], PAINT_TAPS[99]);
    paint_tap(&lo, &hi, uv, major_axis, minor_axis, PAINT_AT[50], PAINT_TAPS[100], PAINT_TAPS[101]);
    paint_tap(&lo, &hi, uv, major_axis, minor_axis, PAINT_AT[51], PAINT_TAPS[102], PAINT_TAPS[103]);
    paint_tap(&lo, &hi, uv, major_axis, minor_axis, PAINT_AT[52], PAINT_TAPS[104], PAINT_TAPS[105]);
    paint_tap(&lo, &hi, uv, major_axis, minor_axis, PAINT_AT[53], PAINT_TAPS[106], PAINT_TAPS[107]);
    paint_tap(&lo, &hi, uv, major_axis, minor_axis, PAINT_AT[54], PAINT_TAPS[108], PAINT_TAPS[109]);
    paint_tap(&lo, &hi, uv, major_axis, minor_axis, PAINT_AT[55], PAINT_TAPS[110], PAINT_TAPS[111]);
    paint_tap(&lo, &hi, uv, major_axis, minor_axis, PAINT_AT[56], PAINT_TAPS[112], PAINT_TAPS[113]);
    paint_tap(&lo, &hi, uv, major_axis, minor_axis, PAINT_AT[57], PAINT_TAPS[114], PAINT_TAPS[115]);
    paint_tap(&lo, &hi, uv, major_axis, minor_axis, PAINT_AT[58], PAINT_TAPS[116], PAINT_TAPS[117]);
    paint_tap(&lo, &hi, uv, major_axis, minor_axis, PAINT_AT[59], PAINT_TAPS[118], PAINT_TAPS[119]);
    paint_tap(&lo, &hi, uv, major_axis, minor_axis, PAINT_AT[60], PAINT_TAPS[120], PAINT_TAPS[121]);
    paint_tap(&lo, &hi, uv, major_axis, minor_axis, PAINT_AT[61], PAINT_TAPS[122], PAINT_TAPS[123]);
    paint_tap(&lo, &hi, uv, major_axis, minor_axis, PAINT_AT[62], PAINT_TAPS[124], PAINT_TAPS[125]);
    paint_tap(&lo, &hi, uv, major_axis, minor_axis, PAINT_AT[63], PAINT_TAPS[126], PAINT_TAPS[127]);

    let flattest = paint_flattest(lo) + paint_flattest(hi);
    let encoded = flattest.rgb / flattest.a;
    return encoded * encoded;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let p = vec2<i32>(in.pos.xy);
    let texel = vec2<f32>(1.0) / vec2<f32>(textureDimensions(paint_src));
    let uv = in.pos.xy * texel;
    // The composite's film weight rides the source alpha (1 unless an `OccludedSilhouette` opted out).
    let film = textureLoad(paint_src, p, 0).a;
    if (paint_params.blend == 0u) {
        return vec4<f32>(paint_kuwahara(p, uv, texel), film);
    }

    var color = paint_colour(p);
    let strength = paint_strength(
        textureLoad(paint_depth, p, 0),
        uv,
        paint_params.inv_view_proj,
        paint_params.cam_pos,
        paint_params.view_forward,
        paint_params.viewmodel_slice,
        paint_params.strength,
        paint_params.near,
    );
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
