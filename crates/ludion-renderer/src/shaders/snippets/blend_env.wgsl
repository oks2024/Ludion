// The blended mesh's reflection bindings, apart from `mesh.wgsl` because the terrain declares them
// too: its group 3 is then the mesh's, one bind-group layout for both (mesh, terrain).

// The reflection resources a mesh reads for its own indirect specular (`blend_fill`): a blended mesh has
// no opaque surface targets for the `reflections` pass to fill, and a coated one has two lobes for one set
// of them, so `fs_blend`/`fs_blend_layer` and the coated `fs_main`/`fs_medium` compute a fill inline. They
// mirror the pass's bindings (`reflections.wgsl`); every other mesh draw binds fallbacks and never reads
// them.
@group(3) @binding(12) var blend_sky_cube: texture_cube<f32>;
@group(3) @binding(13) var blend_probe_cubes: texture_cube_array<f32>;
@group(3) @binding(14) var blend_probe_emissive: texture_cube_array<f32>;
@group(3) @binding(15) var blend_probe_live: texture_2d<f32>;
struct ProbeList {
    // x = the probe count (0 skips the probe path), y = the cube's max LOD.
    header: vec4<f32>,
    // The frame's `LightHeader.grid`, the cluster cell lookup's input.
    grid: vec4<f32>,
    // rgb = the live sun's colour, zero without a sun; w unused.
    sun: vec4<f32>,
    // The ranked probes; bit `k` of a cell's mask is `probes[k]`.
    probes: array<ShadeProbe, 32>,
}
@group(3) @binding(16) var<uniform> blend_probe_list: ProbeList;
@group(3) @binding(17) var<storage, read> blend_probe_mask: array<u32>;
// The direct sunlight of each flagged probe's capture under a white sun (the cube array above as a
// fallback when no probe has one; a probe sets `params.w` to sample it).
@group(3) @binding(19) var blend_probe_sunlight: texture_cube_array<f32>;
