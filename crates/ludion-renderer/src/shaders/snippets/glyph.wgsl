// Shared glyph-atlas coverage for the world-space text pass and the screen-space UI text pass: the
// atlas bindings (@group 1) and `glyph_coverage`. Composed ahead of each pass's own `VsIn`, `VsOut`
// and stages (Plan/shader-bindgen.md decision 16), so the coverage lives in one place instead of
// two copies.
@group(1) @binding(0) var atlas_tex: texture_2d<f32>;
@group(1) @binding(1) var atlas_sampler: sampler;

// An SDF atlas stores signed distance in alpha with the edge at 0.5; one alpha unit is 2 * spread
// texels. `sdf` is that spread for an SDF atlas and 0 for a bitmap one.

// Half a screen pixel in stored-alpha units. The uv derivatives give texels per pixel and, unlike
// fwidth(alpha), do not collapse on a stroke's ridge. The longer axis is the conservative
// (anti-aliased) choice under perspective.
fn sdf_half_px(uv: vec2<f32>, spread: f32) -> f32 {
    let dims = vec2<f32>(textureDimensions(atlas_tex, 0));
    let texels_per_px = max(length(dpdx(uv) * dims), length(dpdy(uv) * dims));
    return max(texels_per_px, 1e-4) / (4.0 * max(spread, 1.0));
}

// Coverage of the region alpha >= edge: a linear ramp of half-width `half` (alpha units), capped at
// `edge` so alpha 0 stays uncovered and the padding stays empty however far the text is minified.
fn sdf_ramp(a: f32, edge: f32, half: f32) -> f32 {
    let h = max(min(half, edge), 1e-6);
    return clamp((a - edge) / (2.0 * h) + 0.5, 0.0, 1.0);
}

// Both coverages are computed, then selected: `textureSample` and the derivatives must stay in
// uniform control flow, and the bitmap result stays the sampled alpha untouched.
fn glyph_coverage(uv: vec2<f32>, sdf: f32) -> f32 {
    let a = textureSample(atlas_tex, atlas_sampler, uv).a;
    let w = sdf_half_px(uv, sdf);
    return select(a, sdf_ramp(a, 0.5, w), sdf > 0.5);
}
