// Particle pass: instanced camera-facing analytic discs, premultiplied, into the HDR target. Drawn
// inside the scene pass between the sprites and the world-space text. Unlit by default: the authored
// colour is the look. A lit instance's colour is shaded once per centre in the vertex stage.
//
// An untextured particle is one radial falloff evaluated on the quad, shaped by a per-instance
// `softness` that runs from a hard anti-aliased edge to a gaussian. That is what makes an ember and a
// smoke puff one branch-free shader, and what lets an emitter animate a particle's size and colour as
// a per-frame float write. A textured particle replaces the disc with its sheet cell (@group 3): the
// premultiplied texel's alpha is the coverage and `softness` is ignored.
//
// A world particle with a `soft` distance fades as it nears opaque geometry: its weight scales by the
// view-depth gap to the scene behind it over `soft`, read from a copy of the scene depth (group 3
// binding 2; the pass's own depth attachment cannot be sampled).
//
// Both are pipeline variants (`TEXTURED`, `SOFT`), so a plain particle runs exactly the disc code.
// An override is uniform, so the texel sample under `if (TEXTURED)` stays in uniform control flow.
// Every draw binds group 3 (a plain run binds white and a 1x1 dummy depth it never reads).
//
// Alpha and additive particles share this one pipeline, one buffer and one sort: the blend is
// `(One, OneMinusSrcAlpha)` on both channels, so the fragment premultiplies its colour and an
// additive instance simply reports zero output alpha — the destination is then never attenuated and
// the weighted colour is added on top.
//
// The `Camera` uniform (@group 0), the clustered light set (@group 1) and `shade_two_sided` are
// shared snippets composed ahead of this file (`snippets/camera.wgsl`, `lights.wgsl`,
// `billboard_light.wgsl`). A lit centre takes the lit sprite's light rule — one cluster lookup, the
// cell a sprite fragment at that point would read; the vertex stage has no derivatives, and the loop
// needs none. An HDR value above 1 rides the bloom chain exactly like an emissive mesh.

@group(3) @binding(0) var particle_tex: texture_2d<f32>;
@group(3) @binding(1) var particle_sampler: sampler;
@group(3) @binding(2) var particle_depth: texture_depth_2d;
@group(3) @binding(3) var<uniform> particle_view: ParticleView;

// The inverse of the depth-remapped view-projection the scene depth was written with, so a surface
// decodes to its own position even when a viewmodel slice shifts the world's depth range.
struct ParticleView {
    inv_view_proj: mat4x4<f32>,
};

override TEXTURED: bool = false;
override SOFT: bool = false;

struct VsIn {
    @location(0) center: vec3<f32>,
    // Unit camera-basis axes, already resolved on the CPU (the sprite pass's billboarding).
    @location(1) right: vec3<f32>,
    @location(2) up: vec3<f32>,
    @location(3) color: vec4<f32>,
    // x = disc diameter in world units, y = softness in [0, 1], z = the additive flag (0 or 1),
    // w = the lit flag (0 or 1).
    @location(4) params: vec4<f32>,
    // ParticleEmitter.medium: the scale on the medium's optical depth to this disc, read by `vs_depth` only.
    @location(5) medium: f32,
    // xyz = the world streak vector (velocity x stretch / 60; zero draws the disc), w = the shadowed flag
    // (0 or 1): a lit centre also takes the sun and local-light shadow taps.
    @location(6) motion: vec4<f32>,
    // The sampled sheet cell (u0, v0, u1, v1), top-left origin.
    @location(7) uv: vec4<f32>,
    // x = the textured flag (0 or 1; the variant carries it), y = the soft-fade distance in metres (0 never fades), z = the lit wrap in [0, 1], w = 0.
    @location(8) extra: vec4<f32>,
};

// The quad's world corner, its position in disc radii and the capsule's core half-length in the same
// radii (0 for a disc). A streak runs the quad along the screen-facing side of the velocity axis: the
// disc's width across, `size + |streak|` along, so the core is `|streak|` long and both ends are
// half-discs. `unit` is the corner on the sheet: [0, 1] across the diameter, and along the whole
// capsule for a streak, so the padding fringe falls just outside.
struct ParticleQuad {
    world: vec3<f32>,
    local: vec2<f32>,
    core: f32,
    unit: vec2<f32>,
};

fn particle_quad(in: VsIn, vi: u32) -> ParticleQuad {
    let corner = CORNERS[vi] * QUAD_PAD;
    var q: ParticleQuad;
    q.world = in.center + corner.x * in.params.x * in.right + corner.y * in.params.x * in.up;
    // The corner spans half the diameter, so doubling puts the rim at length 1 whatever the size.
    q.local = corner * 2.0;
    q.core = 0.0;
    q.unit = q.local * 0.5 + 0.5;
    let reach = length(in.motion.xyz);
    if (reach > 0.0) {
        let axis = in.motion.xyz / reach;
        let ortho = camera.view_forward.w > 0.5;
        let view_dir = select(in.center - camera.cam_pos.xyz, camera.view_forward.xyz, ortho);
        var side = cross(axis, view_dir);
        let side_len = length(side);
        side = select(in.right, side / max(side_len, 1e-6), side_len > 1e-4);
        let size = in.params.x;
        q.world = in.center + corner.x * size * side + corner.y * (size + reach) * axis;
        q.local = vec2<f32>(corner.x * 2.0, corner.y * 2.0 * (size + reach) / size);
        q.core = reach / size;
        q.unit = vec2<f32>(q.unit.x, q.local.y * size / (size + reach) * 0.5 + 0.5);
    }
    return q;
}

// A lit centre's light: one cluster lookup, the cell a sprite fragment there would read. A shadowed
// particle adds one sun tap and one tap per granted local light (no backlight); the rest take the
// lit sprite's unshadowed rule.
fn particle_light(in: VsIn) -> vec3<f32> {
    let c = camera.view_proj * vec4<f32>(in.center, 1.0);
    let ndc = c.xy / max(abs(c.w), 1e-4);
    let frag = vec2<f32>(ndc.x * 0.5 + 0.5, 0.5 - ndc.y * 0.5) / lights.grid.xy;
    let n = cross(in.right, in.up);
    let cloud = billboard_sun_cloud(in.center);
    if (in.motion.w > 0.5) {
        return shade_billboard_shadowed(in.center, n, frag, true, 0.0, 0.0, cloud, in.extra.z);
    }
    return shade_two_sided(in.center, n, frag, cloud, in.extra.z);
}

struct VsOut {
    @builtin(position) clip: vec4<f32>,
    // The fragment's position on the disc, normalized so the rim sits at length 1.
    @location(0) local: vec2<f32>,
    @location(1) color: vec4<f32>,
    @location(2) @interpolate(flat) params: vec4<f32>,
    @location(3) @interpolate(flat) core: f32,
    @location(4) unit: vec2<f32>,
    @location(5) @interpolate(flat) rect: vec4<f32>,
    @location(6) world: vec3<f32>,
    @location(7) @interpolate(flat) soft: f32,
};

// The fragment's fade against the opaque scene: the view-depth gap from the particle at `world` to
// the surface behind its pixel, over `soft`, clamped to [0, 1]. Exactly 1 when `soft` is 0.
fn soft_fade(clip: vec4<f32>, world: vec3<f32>, soft: f32) -> f32 {
    let dims = textureDimensions(particle_depth);
    let px = min(vec2<u32>(clip.xy), dims - vec2<u32>(1u));
    let d = textureLoad(particle_depth, px, 0);
    let uv = clip.xy / vec2<f32>(dims);
    let scene_w = world_from_depth(uv, d, particle_view.inv_view_proj);
    let gap = view_depth(scene_w) - view_depth(world);
    return select(1.0, clamp(gap / soft, 0.0, 1.0), soft > 0.0);
}

// The distance of `p` along the view axis. The forward lane is set only under an orthographic
// projection; a perspective one's clip w is the view depth (the viewmodel remap only touches z).
fn view_depth(p: vec3<f32>) -> f32 {
    let ortho = dot(p - camera.cam_pos.xyz, camera.view_forward.xyz);
    return select((camera.view_proj * vec4<f32>(p, 1.0)).w, ortho, camera.view_forward.w > 0.5);
}

// The sheet texel under the fragment, zeroed outside the cell so the clamped sample never smears
// into the padding fringe. The cell is inset by half a texel, so linear filtering never reads the
// neighbouring frame. Called only under `TEXTURED`, which keeps the sample in uniform control flow.
fn sheet_texel(unit: vec2<f32>, rect: vec4<f32>) -> vec4<f32> {
    let st = vec2<f32>(unit.x, 1.0 - unit.y);
    let half = 0.5 / vec2<f32>(textureDimensions(particle_tex));
    let uv = mix(rect.xy + half, rect.zw - half, clamp(st, vec2<f32>(0.0), vec2<f32>(1.0)));
    let texel = textureSample(particle_tex, particle_sampler, uv);
    let inside = all(st >= vec2<f32>(0.0)) && all(st <= vec2<f32>(1.0));
    return select(vec4<f32>(0.0), texel, inside);
}

@vertex
fn vs_main(in: VsIn, @builtin(vertex_index) vi: u32) -> VsOut {
    let q = particle_quad(in, vi);

    var out: VsOut;
    out.clip = camera.view_proj * vec4<f32>(q.world, 1.0);
    out.local = q.local;
    out.core = q.core;
    var color = in.color;
    if (in.params.w > 0.5) {
        color = vec4<f32>(in.color.rgb * particle_light(in), in.color.a);
    }
    out.color = color;
    out.params = in.params;
    out.unit = q.unit;
    out.rect = in.uv;
    out.world = q.world;
    out.soft = in.extra.y;
    return out;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    // A capsule measures from its core segment; a disc (`core` 0) keeps its own radial distance.
    let reach = vec2<f32>(in.local.x, max(abs(in.local.y) - in.core, 0.0));
    let d = length(select(in.local, reach, in.core > 0.0));

    // Hard end: analytic anti-aliasing over one screen-space texel of the radial distance, centred
    // on the rim, so the edge is one pixel wide at any particle size and any distance.
    let aa = max(fwidth(d), 1e-6);
    let hard = 1.0 - smoothstep(1.0 - aa, 1.0 + aa, d);

    // Soft end: a gaussian shifted and rescaled to reach exactly zero at the rim, so the quad's own
    // edge is never visible however soft the particle is.
    let rim = exp(-SOFT_FALLOFF);
    let soft = clamp((exp(-SOFT_FALLOFF * d * d) - rim) / (1.0 - rim), 0.0, 1.0);

    let coverage = mix(hard, soft, clamp(in.params.y, 0.0, 1.0));
    var weight = clamp(in.color.a, 0.0, 1.0) * coverage;
    var rgb = in.color.rgb * weight;
    if (TEXTURED) {
        // The premultiplied texel's alpha is the coverage, its colour tints.
        let texel = sheet_texel(in.unit, in.rect);
        let a = clamp(in.color.a, 0.0, 1.0);
        weight = a * texel.a;
        rgb = in.color.rgb * texel.rgb * a;
    }
    if (SOFT) {
        let fade = soft_fade(in.clip, in.world, in.soft);
        weight = weight * fade;
        rgb = rgb * fade;
    }
    // Premultiplied output. An additive instance withholds the alpha, which under
    // `(One, OneMinusSrcAlpha)` is what turns the same `over` blend into a plain add.
    let alpha = select(weight, 0.0, in.params.z > 0.5);
    return vec4<f32>(rgb, alpha);
}

// The transparent layer's twin of the vertex stage (`snippets/transparent_layer.wgsl`): the same
// quad, plus the world position the distance is measured at. Only a lit additive is shaded: its
// claim comes from the colour it adds.
struct DepthOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) local: vec2<f32>,
    @location(1) color: vec4<f32>,
    @location(2) @interpolate(flat) params: vec4<f32>,
    @location(3) world: vec3<f32>,
    @location(4) @interpolate(flat) medium: f32,
    @location(5) @interpolate(flat) core: f32,
    @location(6) unit: vec2<f32>,
    @location(7) @interpolate(flat) rect: vec4<f32>,
    @location(8) @interpolate(flat) soft: f32,
};

@vertex
fn vs_depth(in: VsIn, @builtin(vertex_index) vi: u32) -> DepthOut {
    let q = particle_quad(in, vi);

    var out: DepthOut;
    out.clip = camera.view_proj * vec4<f32>(q.world, 1.0);
    out.local = q.local;
    out.core = q.core;
    var color = in.color;
    if (in.params.w > 0.5 && in.params.z > 0.5) {
        // A lit additive claims from the colour it adds, shaded exactly as `vs_main` does.
        color = vec4<f32>(in.color.rgb * particle_light(in), in.color.a);
    }
    out.color = color;
    out.params = in.params;
    out.world = q.world;
    out.medium = in.medium;
    out.unit = q.unit;
    out.rect = in.uv;
    out.soft = in.extra.y;
    return out;
}

// The twin of `fs_main`: the same coverage, reduced to the weight the colour pass blends with. An
// additive instance claims its brightest channel, clamped to 1, as the sprite pass does.
@fragment
fn fs_depth(in: DepthOut) -> @location(0) vec4<f32> {
    // A capsule measures from its core segment; a disc (`core` 0) keeps its own radial distance.
    let reach = vec2<f32>(in.local.x, max(abs(in.local.y) - in.core, 0.0));
    let d = length(select(in.local, reach, in.core > 0.0));
    let aa = max(fwidth(d), 1e-6);
    let hard = 1.0 - smoothstep(1.0 - aa, 1.0 + aa, d);
    let rim = exp(-SOFT_FALLOFF);
    let soft = clamp((exp(-SOFT_FALLOFF * d * d) - rim) / (1.0 - rim), 0.0, 1.0);
    let coverage = mix(hard, soft, clamp(in.params.y, 0.0, 1.0));
    var weight = clamp(in.color.a, 0.0, 1.0) * coverage;
    var rgb = in.color.rgb * weight;
    if (TEXTURED) {
        let texel = sheet_texel(in.unit, in.rect);
        let a = clamp(in.color.a, 0.0, 1.0);
        weight = a * texel.a;
        rgb = in.color.rgb * texel.rgb * a;
    }
    if (SOFT) {
        weight = weight * soft_fade(in.clip, in.world, in.soft);
    }
    if (in.params.z > 0.5) {
        weight = weight * min(1.0, max(rgb.r, max(rgb.g, rgb.b)));
    }
    return transparent_layer(in.world, weight, in.medium);
}
