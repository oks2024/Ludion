// The terrain pipelines' group 4, vertex maths and normal read (terrain, terrain_prepass,
// terrain_shadow); the layout is specified in `terrain.rs`.

struct TerrainLayerParams {
    base_roughness: vec4<f32>,
    // x = metallic, y = porosity, z = normal scale, w = occlusion strength.
    metallic_porosity: vec4<f32>,
    // x = map repeats per metre.
    tiling: vec4<f32>,
    // x = the `TERRAIN_*_MAP` and `TERRAIN_TRIPLANAR` bits.
    flags: vec4<u32>,
};

struct TerrainParams {
    origin: vec3<f32>,
    spacing: f32,
    size: vec2<u32>,
    half_extent: vec2<f32>,
    layer_count: u32,
    layers: array<TerrainLayerParams, 8>,
};

@group(4) @binding(0) var<uniform> terrain: TerrainParams;
@group(4) @binding(1) var terrain_height: texture_2d<f32>;
@group(4) @binding(2) var terrain_normal: texture_2d<f32>;
@group(4) @binding(3) var terrain_sampler: sampler;
@group(4) @binding(4) var terrain_weights_a: texture_2d<f32>;
@group(4) @binding(5) var terrain_weights_b: texture_2d<f32>;
@group(4) @binding(6) var terrain_albedo: texture_2d_array<f32>;
@group(4) @binding(7) var terrain_surface: texture_2d_array<f32>;
@group(4) @binding(8) var terrain_layer_sampler: sampler;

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

const TERRAIN_ALBEDO_MAP: u32 = 1u;
const TERRAIN_SURFACE_MAP: u32 = 2u;
const TERRAIN_TRIPLANAR: u32 = 4u;

// Mirrors `terrain.rs::PATCH_QUADS`.
const TERRAIN_PATCH_QUADS: u32 = 16u;

struct TerrainVertex {
    world: vec3<f32>,
    // The morphed point coordinate, which the normal is sampled at.
    q: vec2<f32>,
}

fn terrain_local(q: vec2<u32>) -> vec2<f32> {
    return vec2<f32>(
        -terrain.half_extent.x + f32(q.x) * terrain.spacing,
        -terrain.half_extent.y + f32(q.y) * terrain.spacing,
    );
}

fn terrain_height_at(q: vec2<u32>) -> f32 {
    return textureLoad(terrain_height, vec2<i32>(q), 0).r;
}

// Vertex `vi` of the patch (`cell`, `morph`, `drop`), morphed for a view from `eye_xz` and lowered
// by its corner drops, interpolated: `terrain/mirror.rs::vertex`, line for line.
fn terrain_vertex(
    cell: vec4<u32>,
    morph: vec4<f32>,
    drop: vec4<f32>,
    vi: u32,
    eye_xz: vec2<f32>,
) -> TerrainVertex {
    let size = terrain.size;
    let n = TERRAIN_PATCH_QUADS + 1u;
    let g = vec2<u32>(vi % n, vi / n);
    let stride = 1u << cell.z;
    // May exceed size - 1.
    let p0 = vec2<u32>(cell.x + g.x * stride, cell.y + g.y * stride);
    let q0 = min(p0, size - vec2<u32>(1u));
    // Odd x moves −x and odd z moves +z, only on an axis where p0 is inside the grid.
    let p1 = vec2<u32>(
        select(p0.x, p0.x - stride, g.x % 2u == 1u && p0.x < size.x),
        select(p0.y, p0.y + stride, g.y % 2u == 1u && p0.y < size.y),
    );
    let q1 = min(p1, size - vec2<u32>(1u));
    let away = distance(eye_xz, terrain.origin.xz + terrain_local(q0));
    let k = clamp((away - morph.x) * morph.y, 0.0, 1.0);
    // `mix` spelled out: exact at both ends.
    let xz = terrain_local(q0) * (1.0 - k) + terrain_local(q1) * k;
    let t = vec2<f32>(g) / f32(TERRAIN_PATCH_QUADS);
    let near = drop.x * (1.0 - t.x) + drop.y * t.x;
    let far = drop.z * (1.0 - t.x) + drop.w * t.x;
    let lowered = near * (1.0 - t.y) + far * t.y;
    let y = terrain_height_at(q0) * (1.0 - k) + terrain_height_at(q1) * k - lowered;
    let q = vec2<f32>(q0) * (1.0 - k) + vec2<f32>(q1) * k;
    return TerrainVertex(terrain.origin + vec3<f32>(xz.x, y, xz.y), q);
}

struct TerrainFarVertex {
    world: vec3<f32>,
    // The morphed point in walkable coordinates; negative or past the grid in the ring.
    q: vec2<f32>,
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

fn terrain_normal_from(n: vec2<f32>) -> vec3<f32> {
    return vec3<f32>(n.x, sqrt(max(0.0, 1.0 - n.x * n.x - n.y * n.y)), n.y);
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
    point.height = point.height * (1.0 - s) + h_far * s;
    let far_normal = terrain_normal_from(terrain_far_bilinear(terrain_far_normal, cell, f).rg);
    point.normal = normalize(point.normal * (1.0 - s) + far_normal * s);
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
        normalize(a.normal * (1.0 - k) + b.normal * k),
        a.weights_a * (1.0 - k) + b.weights_a * k,
        a.weights_b * (1.0 - k) + b.weights_b * k,
    );
}

// Whether the world position lies over the walkable square, where the point textures apply.
fn terrain_walkable(world: vec3<f32>) -> bool {
    return all(abs(world.xz - terrain.origin.xz) <= terrain.half_extent);
}

// Where the point textures hold the point coordinate `q`.
fn terrain_uv(q: vec2<f32>) -> vec2<f32> {
    return (q + 0.5) / vec2<f32>(terrain.size);
}

// The unit surface normal at the point coordinate `q`; the texture holds its x and z.
fn terrain_normal_at(q: vec2<f32>) -> vec3<f32> {
    let uv = terrain_uv(q);
    return terrain_normal_from(textureSampleLevel(terrain_normal, terrain_sampler, uv, 0.0).rg);
}
