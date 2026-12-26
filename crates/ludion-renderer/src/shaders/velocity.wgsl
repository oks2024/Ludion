// The moving meshes' share of the velocity target: each is redrawn over the camera's motion with its
// own, `previous_view_proj * to_previous(model)` per listed mesh.
//
// Like `decal_receiver.wgsl` there is no depth attachment: a fragment writes only where its depth
// matches the opaque pass's `scene_depth`, with the same screen-door and cutout discards, so a mesh
// hidden behind another surface claims nothing. The vertex inputs and the `recv_*` bindings 0-3 are
// that shader's verbatim. The `Camera` uniform and the bone palette (@group 0), the shared `BAYER4`
// tile and the per-draw material (@group 4) are snippets composed ahead of this file.

struct VsIn {
    @location(0) position: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) vertex_color: vec4<f32>,
    @location(3) vertex_material: vec4<f32>,
    @location(4) uv: vec2<f32>,
    @location(5) tangent: vec4<f32>,
    @location(6) m0: vec4<f32>,
    @location(7) m1: vec4<f32>,
    @location(8) m2: vec4<f32>,
    @location(9) m3: vec4<f32>,
    @location(10) color: vec4<f32>,
    @location(11) instance_material: vec4<f32>,
    @location(12) n0: vec4<f32>,
    @location(13) n1: vec4<f32>,
    @location(14) n2: vec4<f32>,
    @location(15) n3: vec4<f32>,
    @location(16) fade: vec4<f32>,
    @location(17) flash: vec4<f32>,
    @location(18) weights: vec4<f32>,
    @location(19) bones: vec4<u32>,
    // Declared to match the shared `MeshInstanceRaw` layout (the mesh pass's rim lane); unread here.
    @location(20) rim: vec4<f32>,
    // Declared to match the shared `MeshInstanceRaw` layout (the mesh pass's medium lane); unread here.
    @location(21) medium: vec3<f32>,
};

// Where this draw's instances start in `recv_ids`. `culled` is 1 when the draw reads the cull's
// compacted camera-view slice, whose instances carry their bucket-local source index (+1) in the
// medium lane's `y`; `inst_first` is the bucket's first slot in that slice.
struct RecvDraw {
    base: u32,
    culled: u32,
    inst_first: u32,
    pad0: u32,
}

// A `MeshInstanceRaw` (224 bytes), read only for its medium lane (`rest[9]`).
struct RecvInstance {
    model: mat4x4<f32>,
    rest: array<vec4<f32>, 10>,
}

// `recv_ids` entry of an instance that is not listed.
const RECV_NONE: u32 = 0xFFFFFFFFu;

// The opaque pass's depth, at the render extent (loaded, never filtered).
@group(1) @binding(0) var recv_depth: texture_depth_2d;
// The entry in `recv_motions` of every instance of every mesh draw, the draws' `sources` concatenated.
@group(1) @binding(1) var<storage, read> recv_ids: array<u32>;
@group(1) @binding(2) var<uniform> recv_draw: RecvDraw;
// The instance buffer the draw's instances come from (the cull's output when `recv_draw.culled`).
@group(1) @binding(3) var<storage, read> recv_instances: array<RecvInstance>;
// Current world space to the previous tick's clip space, per listed mesh.
@group(1) @binding(4) var<storage, read> recv_motions: array<mat4x4<f32>>;

// The same tolerance as the decal receivers' redraw.
const DEPTH_SLACK: f32 = 1e-3;
const DEPTH_FLOOR: f32 = 1e-7;

struct VsOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) world: vec3<f32>,
    @location(1) @interpolate(flat) fade: vec2<f32>,
    @location(2) @interpolate(flat) instance: u32,
    @location(3) uv: vec2<f32>,
    // The scene pass's own `vertex_color * color`, so the cutout coverage interpolates identically.
    @location(4) color: vec4<f32>,
};

@vertex
fn vs_main(in: VsIn, @builtin(instance_index) instance: u32) -> VsOut {
    let model = mat4x4<f32>(in.m0, in.m1, in.m2, in.m3);
    var position = in.position;
    let bone_offset = u32(in.fade.z);
    if (bone_offset != 0u) {
        let skin = skin_matrix(bone_offset, in.bones, in.weights);
        position = (skin * vec4<f32>(position, 1.0)).xyz;
    }
    let world = model * vec4<f32>(position, 1.0);
    var out: VsOut;
    out.clip = camera.view_proj * world;
    out.world = world.xyz;
    out.fade = in.fade.xy;
    out.instance = instance;
    out.uv = in.uv;
    out.color = in.vertex_color * in.color;
    return out;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    // The prepass's screen-door discard, over the same tile at the same extent.
    var eff_fade = 1.0;
    if (in.world.y > in.fade.y) {
        eff_fade = in.fade.x;
    }
    let bx = u32(in.clip.x) % 4u;
    let by = u32(in.clip.y) % 4u;
    if (eff_fade <= BAYER4[by * 4u + bx]) {
        discard;
    }
    var coverage = in.color.a;
    if ((material.flags & (MATERIAL_ALPHA_MASK | MATERIAL_BASE_COLOR)) == (MATERIAL_ALPHA_MASK | MATERIAL_BASE_COLOR)) {
        coverage = coverage * textureSample(base_color_tex, material_samp, in.uv).a;
    }
    if (material_masked(coverage)) {
        discard;
    }
    let scene = textureLoad(recv_depth, vec2<i32>(in.clip.xy), 0);
    if (abs(in.clip.z - scene) > DEPTH_SLACK * (1.0 - scene) + DEPTH_FLOOR) {
        discard;
    }
    var local = in.instance;
    if (recv_draw.culled != 0u) {
        local = u32(recv_instances[recv_draw.inst_first + in.instance].rest[9].y) - 1u;
    }
    let id = recv_ids[recv_draw.base + local];
    if (id == RECV_NONE) {
        discard;
    }
    // A point behind the previous camera is held just in front of it, and the length is capped so
    // the half-float target never overflows.
    let previous = recv_motions[id] * vec4<f32>(in.world, 1.0);
    let ndc = previous.xy / max(previous.w, 1e-4);
    let uv = in.clip.xy / vec2<f32>(textureDimensions(recv_depth));
    let velocity = uv - vec2<f32>(ndc.x * 0.5 + 0.5, 0.5 - ndc.y * 0.5);
    let scale = min(1.0, 4.0 / max(length(velocity), 1e-6));
    return vec4<f32>(velocity * scale, 0.0, 0.0);
}
