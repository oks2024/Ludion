// The terrain pipelines' group 4, vertex maths and normal read (terrain, terrain_prepass,
// terrain_receiver, terrain_shadow); the layout is specified in `terrain.rs`.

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

fn terrain_normal_from(n: vec2<f32>) -> vec3<f32> {
    return vec3<f32>(n.x, sqrt(max(0.0, 1.0 - n.x * n.x - n.y * n.y)), n.y);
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
