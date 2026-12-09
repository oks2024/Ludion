// The far ring's group 4 bindings and vertex path, for the pipelines a camera draws (terrain,
// terrain_prepass, terrain_receiver); composed after `terrain.wgsl`.

struct TerrainFarParams {
    // The virtual grid's points, and where the walkable grid starts in them.
    size: vec2<u32>,
    offset: vec2<u32>,
    far_size: vec2<u32>,
    far_half_extent: vec2<f32>,
    far_spacing: f32,
    // The band over which heights go from the walkable edge to the far grid, in metres.
    blend: f32,
};

// Zeros and 1x1 textures without a far ring; only the far vertex path reads them.
@group(4) @binding(9) var<uniform> terrain_far: TerrainFarParams;
@group(4) @binding(10) var terrain_far_height: texture_2d<f32>;
@group(4) @binding(11) var terrain_far_normal: texture_2d<f32>;
@group(4) @binding(12) var terrain_far_weights_a: texture_2d<f32>;
@group(4) @binding(13) var terrain_far_weights_b: texture_2d<f32>;

struct TerrainFarVertex {
    world: vec3<f32>,
    // The morphed point in walkable coordinates; negative or past the grid in the ring.
    q: vec2<f32>,
    // The morphed vertex's place in its patch and its morph factor, as in `TerrainVertex`.
    t: vec2<f32>,
    k: f32,
    normal: vec3<f32>,
    weights_a: vec4<f32>,
    weights_b: vec4<f32>,
}

// One virtual point.
struct TerrainFarPoint {
    height: f32,
    normal: vec3<f32>,
    weights_a: vec4<f32>,
    weights_b: vec4<f32>,
}

// `t` at the point `q`, clamped onto it: weights without per-point values are 1x1.
fn terrain_texel_at(t: texture_2d<f32>, q: vec2<u32>) -> vec4<f32> {
    return textureLoad(t, vec2<i32>(min(q, textureDimensions(t) - vec2<u32>(1u))), 0);
}

fn terrain_far_bilinear(t: texture_2d<f32>, i: vec2<u32>, f: vec2<f32>) -> vec4<f32> {
    let near_row = terrain_texel_at(t, i) * (1.0 - f.x) + terrain_texel_at(t, i + vec2<u32>(1u, 0u)) * f.x;
    let far_row = terrain_texel_at(t, i + vec2<u32>(0u, 1u)) * (1.0 - f.x) + terrain_texel_at(t, i + vec2<u32>(1u, 1u)) * f.x;
    return near_row * (1.0 - f.y) + far_row * f.y;
}

// Virtual point `qv`: walkable point `qv - offset`, or past the walkable square its edge values
// blended into the far grid's. The height is `terrain/mirror.rs::extended_height`, line for line.
fn terrain_far_point(qv: vec2<u32>) -> TerrainFarPoint {
    let w = vec2<i32>(qv) - vec2<i32>(terrain_far.offset);
    let edge = clamp(w, vec2<i32>(0), vec2<i32>(terrain.size) - vec2<i32>(1));
    let at_edge = vec2<u32>(edge);
    var point = TerrainFarPoint(
        terrain_height_at(at_edge),
        terrain_normal_from(textureLoad(terrain_normal, edge, 0).rg),
        terrain_texel_at(terrain_weights_a, at_edge),
        terrain_texel_at(terrain_weights_b, at_edge),
    );
    if (all(w == edge)) {
        return point;
    }
    let world = terrain.origin.xz + (-terrain.half_extent + vec2<f32>(w) * terrain.spacing);
    let last = vec2<f32>(terrain_far.far_size - vec2<u32>(1u));
    let c = clamp((world - (terrain.origin.xz - terrain_far.far_half_extent)) / terrain_far.far_spacing, vec2<f32>(0.0), last);
    let i = min(floor(c), last - vec2<f32>(1.0));
    let f = c - i;
    let cell = vec2<u32>(i);
    let h_far = terrain_far_bilinear(terrain_far_height, cell, f).r;
    // Chebyshev distance outside the square, from whole points.
    let outside = abs(w - edge);
    let s = clamp(f32(max(outside.x, outside.y)) * terrain.spacing / terrain_far.blend, 0.0, 1.0);
    let far_normal = terrain_normal_from(terrain_far_bilinear(terrain_far_normal, cell, f).rg);
    // The normal of the drawn height `mix(h_edge, h_far, s)`, as a gradient `g` in metres: the two
    // surfaces' gradients blended, plus `(h_far - h_edge) * grad(s)` for the ramp itself. The edge
    // surface is flat across the axes it was clamped on.
    let g_edge = vec2<f32>(-point.normal.x, -point.normal.z) / point.normal.y * vec2<f32>(w == edge);
    let g_far = vec2<f32>(-far_normal.x, -far_normal.z) / far_normal.y;
    // `s` grows along the Chebyshev-major axis; on a tie (the corner diagonals) each axis takes half.
    let major = select(vec2<f32>(0.0), vec2<f32>(1.0), outside == vec2<i32>(max(outside.x, outside.y)));
    let grad_s = select(
        vec2<f32>(0.0),
        vec2<f32>(sign(vec2<f32>(w - edge))) * major / (terrain_far.blend * dot(major, vec2<f32>(1.0))),
        f32(max(outside.x, outside.y)) * terrain.spacing < terrain_far.blend,
    );
    let g = g_edge * (1.0 - s) + g_far * s + (h_far - point.height) * grad_s;
    point.normal = normalize(vec3<f32>(-g.x, 1.0, -g.y));
    point.height = point.height * (1.0 - s) + h_far * s;
    point.weights_a = point.weights_a * (1.0 - s) + terrain_far_bilinear(terrain_far_weights_a, cell, f) * s;
    point.weights_b = point.weights_b * (1.0 - s) + terrain_far_bilinear(terrain_far_weights_b, cell, f) * s;
    return point;
}

// The local xz of virtual point `q`, from the walkable half extent so a walkable point lands on the
// same bits as `terrain_local`.
fn terrain_far_local(q: vec2<u32>) -> vec2<f32> {
    let w = vec2<i32>(q) - vec2<i32>(terrain_far.offset);
    return vec2<f32>(
        -terrain.half_extent.x + f32(w.x) * terrain.spacing,
        -terrain.half_extent.y + f32(w.y) * terrain.spacing,
    );
}

// `terrain_vertex` over the virtual grid, which casts nothing and so has no drop:
// `terrain/mirror.rs::extended_vertex`, line for line.
fn terrain_far_vertex(
    cell: vec4<u32>,
    morph: vec4<f32>,
    vi: u32,
    eye_xz: vec2<f32>,
) -> TerrainFarVertex {
    let size = terrain_far.size;
    let n = TERRAIN_PATCH_QUADS + 1u;
    let g = vec2<u32>(vi % n, vi / n);
    let stride = 1u << cell.z;
    let p0 = vec2<u32>(cell.x + g.x * stride, cell.y + g.y * stride);
    let q0 = min(p0, size - vec2<u32>(1u));
    let p1 = vec2<u32>(
        select(p0.x, p0.x - stride, g.x % 2u == 1u && p0.x < size.x),
        select(p0.y, p0.y + stride, g.y % 2u == 1u && p0.y < size.y),
    );
    let q1 = min(p1, size - vec2<u32>(1u));
    let away = distance(eye_xz, terrain.origin.xz + terrain_far_local(q0));
    let k = clamp((away - morph.x) * morph.y, 0.0, 1.0);
    let xz = terrain_far_local(q0) * (1.0 - k) + terrain_far_local(q1) * k;
    let a = terrain_far_point(q0);
    let b = terrain_far_point(q1);
    let y = a.height * (1.0 - k) + b.height * k;
    let offset = vec2<i32>(terrain_far.offset);
    let q = vec2<f32>(vec2<i32>(q0) - offset) * (1.0 - k) + vec2<f32>(vec2<i32>(q1) - offset) * k;
    return TerrainFarVertex(
        terrain.origin + vec3<f32>(xz.x, y, xz.y),
        q,
        (vec2<f32>(p0) * (1.0 - k) + vec2<f32>(p1) * k - vec2<f32>(cell.xy)) / f32(TERRAIN_PATCH_QUADS * stride),
        k,
        normalize(a.normal * (1.0 - k) + b.normal * k),
        a.weights_a * (1.0 - k) + b.weights_a * k,
        a.weights_b * (1.0 - k) + b.weights_b * k,
    );
}
