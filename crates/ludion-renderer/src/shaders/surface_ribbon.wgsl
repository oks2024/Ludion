// Surface ribbons, drawn in the lit decal pass before the lit decals: each segment is a box round
// two path samples (back faces only); the pixel's world position is rebuilt from `scene_depth`, and
// where the segment owns it the surface is re-lit by the mesh lighting with the ribbon's albedo.
//
// One chunk is two draws over all its segments, a base and a finish (`decal_lit.wgsl` has the blend
// pair). That is exact because the segments of a chunk neither overlap nor cross: each owns the
// half-open wedge between the mitre planes of its two ends.

struct RibbonParams {
    inv_view_proj: mat4x4<f32>,
    // x = one pixel's height at unit distance times the target height, y = 1 when orthographic.
    view: vec4<f32>,
}

// One chunk's ribbon: its anchor relative to the scene origin, and the ribbon's live look.
struct RibbonFrame {
    anchor: vec3<f32>,
    width: f32,
    color: vec4<f32>,
    // x = roughness, negative keeps the receiver's.
    look: vec4<f32>,
}

// One path sample, relative to the chunk's anchor.
struct RibbonPoint {
    position: vec3<f32>,
    strength: f32,
    normal: vec3<f32>,
}

@group(4) @binding(0) var ribbon_depth: texture_depth_2d;
// World normal in `xyz`, roughness in `w` (negative marks a skinned mesh).
@group(4) @binding(1) var ribbon_surface: texture_2d<f32>;
@group(4) @binding(2) var<uniform> ribbon_params: RibbonParams;
@group(4) @binding(3) var<storage, read> ribbon_frames: array<RibbonFrame>;
// `[before, samples..., after]`; a missing neighbour repeats the end sample.
@group(4) @binding(4) var<storage, read> ribbon_samples: array<RibbonPoint>;

const RIBBON_HALF_HEIGHT: f32 = 0.10;
// The least cosine between the view ray and the surface normal used for a pixel's footprint.
const RIBBON_MIN_FACING: f32 = 0.005;
// cos 60° and cos 45°: the angle fade between the receiver and the path's normal.
const RIBBON_FADE_END: f32 = 0.5;
const RIBBON_FADE_START: f32 = 0.70710678;

// The mitre normal at `b`, along the path: the segment's own direction `own` at a missing neighbour
// or a bend over 90°. Both segments at a joint compute it from the same three points.
fn ribbon_mitre(a: vec3<f32>, b: vec3<f32>, c: vec3<f32>, own: vec3<f32>) -> vec3<f32> {
    let into = b - a;
    let out = c - b;
    if (dot(into, into) < 1e-10 || dot(out, out) < 1e-10) {
        return own;
    }
    let u = normalize(into);
    let v = normalize(out);
    if (dot(u, v) < 0.0) {
        return own;
    }
    return normalize(u + v);
}

// One pixel's width across the ribbon, on the surface, at `p` (relative to `anchor`): the pixel
// projected through the surface plane (normal `up`) along the view ray.
fn ribbon_pixel(p: vec3<f32>, anchor: vec3<f32>, side: vec3<f32>, up: vec3<f32>, height: f32) -> f32 {
    let to_eye = camera.cam_pos.xyz - anchor - p;
    let v = normalize(view_to_eye(to_eye, camera.view_forward));
    let reach = mix(length(to_eye), 1.0, ribbon_params.view.y);
    let facing = dot(v, up);
    let grazing = select(-1.0, 1.0, facing >= 0.0) * max(abs(facing), RIBBON_MIN_FACING);
    return reach * ribbon_params.view.x / height * length(side - up * (dot(v, side) / grazing));
}

// How far off the path's plane a pixel is still painted. A wide footprint reaches metres to the
// side, where a ground that is not quite flat leaves the near band.
fn ribbon_band(f: f32) -> f32 {
    return RIBBON_HALF_HEIGHT + 0.05 * f;
}

struct RibbonVsOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) @interpolate(flat) chunk: u32,
    @location(1) @interpolate(flat) segment: u32,
}

// Instance = segment; the chunk is in the vertex index, 36 per chunk.
@vertex
fn vs_ribbon(@builtin(vertex_index) vi: u32, @builtin(instance_index) ii: u32) -> RibbonVsOut {
    let chunk = vi / 36u;
    let frame = ribbon_frames[chunk];
    let a = ribbon_samples[ii];
    let b = ribbon_samples[ii + 1u];
    let c = ribbon_samples[ii + 2u];
    let d = ribbon_samples[ii + 3u];
    var out: RibbonVsOut;
    out.chunk = chunk;
    out.segment = ii;
    let span = c.position - b.position;
    let len = length(span);
    if (len < 1e-5) {
        out.clip = vec4<f32>(0.0);
        return out;
    }
    let dir = span / len;
    let across = cross(normalize(b.normal + c.normal), dir);
    // A segment along its own normal has no side: it draws nothing.
    if (dot(across, across) < 1e-8) {
        out.clip = vec4<f32>(0.0);
        return out;
    }
    let side = normalize(across);
    let up = cross(dir, side);
    let height = f32(textureDimensions(ribbon_depth).y);
    let f = max(
        ribbon_pixel(b.position, frame.anchor, side, up, height),
        ribbon_pixel(c.position, frame.anchor, side, up, height),
    );
    let half_width = 0.5 * frame.width + 0.5 * f;
    // The mitre plane leans by half the bend: the box reaches to its far corner.
    let c0 = dot(ribbon_mitre(a.position, b.position, c.position, dir), dir);
    let c1 = dot(ribbon_mitre(b.position, c.position, d.position, dir), dir);
    let back = half_width * sqrt(max(1.0 - c0 * c0, 0.0)) / max(c0, 0.5);
    let front = half_width * sqrt(max(1.0 - c1 * c1, 0.0)) / max(c1, 0.5);
    let corner = cube_corner(vi % 36u);
    let along = select(-back, len + front, corner.z > 0.0);
    let p = b.position + dir * along
        + side * (corner.x * half_width)
        + up * (corner.y * 1.5 * ribbon_band(f));
    out.clip = camera.view_proj * vec4<f32>(frame.anchor + p, 1.0);
    return out;
}

struct RibbonHit {
    // The coverage.
    c: f32,
    world: vec3<f32>,
    n: vec3<f32>,
    rgb: vec3<f32>,
    roughness: f32,
}

fn ribbon_hit(in: RibbonVsOut) -> RibbonHit {
    var hit: RibbonHit;
    hit.c = 0.0;
    let pixel = vec2<i32>(in.clip.xy);
    let depth = textureLoad(ribbon_depth, pixel, 0);
    let raw = textureLoad(ribbon_surface, pixel, 0);
    if (depth >= 1.0 || raw.w < 0.0) {
        return hit;
    }
    let size = vec2<f32>(textureDimensions(ribbon_depth));
    let uv = in.clip.xy / size;
    let ndc = vec3<f32>(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0, depth);
    let world4 = ribbon_params.inv_view_proj * vec4<f32>(ndc, 1.0);
    let world = world4.xyz / world4.w;
    let frame = ribbon_frames[in.chunk];
    let p = world - frame.anchor;

    let a = ribbon_samples[in.segment];
    let b = ribbon_samples[in.segment + 1u];
    let c = ribbon_samples[in.segment + 2u];
    let d = ribbon_samples[in.segment + 3u];
    let dir = normalize(c.position - b.position);
    let m0 = ribbon_mitre(a.position, b.position, c.position, dir);
    let m1 = ribbon_mitre(b.position, c.position, d.position, dir);
    let e0 = dot(p - b.position, m0);
    let e1 = dot(p - c.position, m1);
    // Half-open: a joint belongs to one segment.
    if (e0 < 0.0 || e1 >= 0.0) {
        return hit;
    }
    let t = clamp(e0 / max(e0 - e1, 1e-6), 0.0, 1.0);
    let up = normalize(mix(b.normal, c.normal, t));
    let across = cross(up, dir);
    if (dot(across, across) < 1e-8) {
        return hit;
    }
    let side = normalize(across);
    let lat = dot(p - b.position, side);
    // A box filter one pixel wide across the ribbon: a mark thinner than a pixel is faint and wide.
    let f = ribbon_pixel(p, frame.anchor, side, up, size.y);
    if (abs(dot(p - mix(b.position, c.position, t), up)) > ribbon_band(f)) {
        return hit;
    }
    let half_width = 0.5 * frame.width;
    let edge = clamp((min(lat + 0.5 * f, half_width) - max(lat - 0.5 * f, -half_width)) / f, 0.0, 1.0);
    let n_r = normalize(raw.xyz);
    let fade = smoothstep(RIBBON_FADE_END, RIBBON_FADE_START, dot(n_r, up));
    hit.c = clamp(edge * mix(b.strength, c.strength, t) * frame.color.a * fade, 0.0, 1.0);
    hit.world = world;
    hit.n = n_r;
    hit.rgb = frame.color.rgb;
    hit.roughness = select(frame.look.x, raw.w, frame.look.x < 0.0);
    return hit;
}

// The AO factor at this fragment, as `mesh.wgsl` samples it.
fn ribbon_ao(frag: vec4<f32>) -> f32 {
    var ao = 1.0;
    if (env.ao.x > 0.5) {
        ao = textureSampleLevel(ao_tex, env_samp, frag.xy * env.ao.yz, 0.0).r;
    }
    return ao;
}

struct RibbonOut {
    @location(0) color: vec4<f32>,
    @location(1) surface: vec4<f32>,
    @location(2) f0: vec4<f32>,
}

fn ribbon_out(color: vec4<f32>, surface: vec4<f32>, f0: vec4<f32>) -> RibbonOut {
    var out: RibbonOut;
    out.color = color;
    out.surface = surface;
    out.f0 = f0;
    return out;
}

// `lit_normal` starts as the receiver's normal and roughness.
@fragment
fn fs_ribbon_copy(in: VsOut) -> RibbonOut {
    let raw = textureLoad(ribbon_surface, vec2<i32>(in.pos.xy), 0);
    return ribbon_out(vec4<f32>(0.0), vec4<f32>(raw.xyz, abs(raw.w)), vec4<f32>(0.0));
}

@fragment
fn fs_ribbon_base(in: RibbonVsOut) -> RibbonOut {
    let s = ribbon_hit(in);
    if (s.c <= 0.0) {
        return ribbon_out(vec4<f32>(0.0), vec4<f32>(0.0), vec4<f32>(0.0));
    }
    let shaded = shade(s.world, s.n, s.rgb, vec3<f32>(s.roughness, 0.0, 0.0), ribbon_ao(in.clip), in.clip.xy, 1.0);
    return ribbon_out(
        vec4<f32>(s.c * hdr_safe(shaded.lit), s.c),
        vec4<f32>(s.c * shaded.n, s.c),
        vec4<f32>(s.c * shaded.f0, s.c),
    );
}

@fragment
fn fs_ribbon_finish(in: RibbonVsOut) -> RibbonOut {
    let s = ribbon_hit(in);
    let roughness = select(0.0, s.c * clamp(s.roughness, 0.045, 1.0), s.c > 0.0);
    return ribbon_out(vec4<f32>(0.0), vec4<f32>(0.0, 0.0, 0.0, roughness), vec4<f32>(0.0));
}
