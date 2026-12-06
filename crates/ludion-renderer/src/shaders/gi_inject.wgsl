// GI dynamic-light injection — one compute entry point that gives every probe the one-bounce
// irradiance arriving from the scene's `GiDynamic`-marked lights, recomputed whole every frame with
// zero history (`Plan/gi-wave3-dynamic-injection.md` §5.2).
//
// IT NEVER MARCHES. `gi_bake.wgsl` already walked the occupancy grid from every probe and wrote down
// which cell each of HIT_RAYS strided rays hit and through which face; static geometry makes that answer
// stable between bakes, so this pass *replays* those HIT_RAYS words instead of tracing again. Two fetches
// per ray where a fresh march is tens of DDA steps — and the leak control comes with it for free,
// because the hit set IS the bake's own visibility: a probe sealed in a room cached no hit outside
// it, so a light outside the wall reaches it through nothing.
//
// WHAT IT INTEGRATES. Per replayed hit: the cell's albedo times the direct light the marked lights
// deposit on the face the ray crossed, in `mesh.wgsl`'s premultiplied convention — the arithmetic of
// `gi_bake.wgsl`'s `direct_at`, verbatim, so the dynamic half of the bounce composes with the baked
// half unit for unit. Three deliberate absences: an escaped ray contributes nothing (the sky is the
// visibility term, and air carries no radiance); the hit cell's *emissive* is not re-added (it is
// static content and already lives in the baked bounce, so adding it here would double-count every
// torch a bolt flies past); and static lights are absent from the bin by construction, so a light
// contributes to exactly one of the two terms.
//
// The output is the RGB DC irradiance per probe plus one luminance L1 vector (`dyn_l1_out`), so the
// reader reconstructs the term against the surface normal like the baked bounce (`sh_l1`). The L1 is
// luminance shared across channels, one volume instead of three — exact for white light, an approximation for colour.
//
// NO PER-PROBE EARLY-OUT (the §15 micro-decision, decided here in the code). A probe's cached hits
// can land anywhere the rays reached, so there is no bin-space neighbourhood that conservatively
// bounds them short of reading the HIT_RAYS words — which is the per-hit skip itself. The skip is therefore
// already minimal: one word read and one compare retires an escaped ray, one more table read retires
// a hit whose cell holds no marked light, and the inner loop simply never runs.
//
// Deterministic per machine, not across machines, exactly where the bake sits: `k` ascends, each bin
// list ascends by construction, one invocation per probe, no atomics and no cross-invocation
// reduction — but the accumulation is GPU float arithmetic.
//
// This is a compute pipeline with an auto-derived bind group layout; shader-bindgen reflects its
// uniform PODs, binding indices and workgroup size into `shader_gen.rs`. Its resources carry an
// `inject_` prefix because bindgen unifies resources by name across all shaders.

struct GiInjectParams {
    // xyz = the voxel grid's world-space origin, w = its cell size in world units. The grid's extent
    // comes from `textureDimensions(inject_albedo)`, exactly as the bake takes it from its occupancy input.
    grid: vec4<f32>,
    // xyz = probes per axis, w = how many entries `inject_light_list` holds. The light loop's bound is the
    // bin slice, not this — it describes the buffer, not the walk.
    counts: vec4<u32>,
    bin: GiBinParams,
    // x = the ray count the bake this frame replays actually traced (`QualityParams::gi_rays`),
    // yzw = pad. A whole new vec4 rather than a reclaimed pad lane, because this struct carried
    // none; it is appended, so every prior field's offset is unchanged.
    rays: vec4<u32>,
};

// `snippets/lights.wgsl`'s `Light`, declared here because `lights.wgsl` also declares its group 1
// bindings, so it cannot be composed into this shader: xyz = world position, w = range;
// rgb = color * intensity (premultiplied), w = a spot's cos_inner; axis = (0, 0, 0, -2) for a point,
// (direction, cos_outer) for a spot. Bindgen unifies it with that snippet's `Light`, so the two
// layouts cannot drift.
struct Light {
    position: vec4<f32>,
    color: vec4<f32>,
    axis: vec4<f32>,
};

@group(0) @binding(0) var<uniform> inject_params: GiInjectParams;
// The grid's per-cell RGBA albedo, `textureLoad`ed at a replayed hit. Never paired with a sampler —
// that is what lets the non-filterable `Rgba32Float` upload satisfy the auto-derived layout with no
// device feature (the rule `gi_bake.rs` states for its own voxel inputs).
@group(0) @binding(1) var inject_albedo: texture_3d<f32>;
// `gi_bake.wgsl`'s hit cache: one packed word per (probe, slot) for the HIT_RAYS strided rays, in the probe
// volumes' own flat order. Bit layout at HIT_FACE_SHIFT below. Slot `k` holds ray
// `k * (inject_params.rays.x / HIT_RAYS)`.
@group(0) @binding(2) var<storage, read> inject_hit_cache: array<u32>;
// The scene's **dynamic** (marked) lights, in `ludion-engine`'s ascending-`EntityId` extract order —
// which is also this shader's float summation order. An unmarked light never reaches this buffer: it
// is baked instead.
@group(0) @binding(3) var<storage, read> inject_light_list: array<Light>;
// `gi_bin.rs`'s world-space bin over `inject_light_list`: one `(offset, count)` per bin cell, then the
// concatenated per-cell index lists. Each cell's list ascends by construction.
@group(0) @binding(4) var<storage, read> inject_bin_table: array<vec2<u32>>;
@group(0) @binding(5) var<storage, read> inject_bin_indices: array<u32>;
// The dynamic irradiance volume, on the static volumes' own probe lattice: rgb = the RGB DC term,
// a = written zero, reserved. Every probe is written every frame — there is no history and no texel
// this pass leaves undefined.
@group(0) @binding(6) var dyn_out: texture_storage_3d<rgba16float, write>;
// The filter entry's inputs: the volume the previous dispatch wrote (only `textureLoad`ed) and the
// bake's per-probe reachability masks (`gi_bake.wgsl`'s `reach` entry; bit `(dx+1) + 3(dy+1) + 9(dz+1)`
// set when that neighbour is joined to the probe by free cells). The filter writes `dyn_out`.
@group(0) @binding(7) var filter_dyn_in: texture_3d<f32>;
@group(0) @binding(8) var<storage, read> inject_reach: array<u32>;
// The luminance L1 volume beside `dyn_out`: xyz = 3·Σ lum(L_k)·dir_k / HIT_RAYS (the static bake's
// `3.0·sh1/n` convention applied to luminance), `dir_k` the slot's real ray direction. The filter
// reads the previous dispatch's copy and smooths it with `dyn_out`'s own mask and weights.
@group(0) @binding(9) var dyn_l1_out: texture_storage_3d<rgba16float, write>;
@group(0) @binding(10) var filter_dyn_l1_in: texture_3d<f32>;

// How many of the bake's rays the hit cache holds, and therefore the gather's budget. `gi_bake.wgsl`'s
// HIT_RAYS must equal this. It is a constant on both sides because it sizes the cache buffer, unlike
// the ray count above it, which is a quality axis.
const HIT_RAYS: u32 = 16u;

// The packed hit word's layout, mirroring `gi_bake.wgsl`'s: flat cell index in bits 0..24, face code
// in 25..27. Codes 0..5 are the six axis faces (0 = -X, 1 = +X, 2 = -Y, 3 = +Y, 4 = -Z, 5 = +Z).
const HIT_FACE_SHIFT: u32 = 25u;
// Face code 6: the cell was entered by no DDA step, so its normal is not an axis and is recomputed
// from `k` alone as the negated ray direction.
const HIT_FACE_BOUNDARY: u32 = 6u;
// Face code 7: the ray escaped the grid, and contributes nothing.
const HIT_FACE_ESCAPED: u32 = 7u;

// Slot `k`'s real ray direction, through the same `k * stride` mapping the bake wrote it under.
fn slot_direction(k: u32, probe_flat: u32) -> vec3<f32> {
    let stride = inject_params.rays.x / HIT_RAYS;
    return probe_ray_direction(k * stride, inject_params.rays.x, probe_flat);
}

// The surface normal at a replayed hit: the axis face the ray crossed to enter the cell, or — for
// the boundary case the DDA reached by no step — the negated ray direction, recomputed from the slot
// index `k` through the same `k * stride` mapping the bake wrote it under, where the stride is
// `inject_params.rays.x / HIT_RAYS` exactly as `gi_bake.wgsl`'s `cache_stride` derives it. This is the one place
// the whole design needs `k` for anything but indexing, and the one place a slot→ray drift would
// show up as a silently wrong normal rather than a compile error.
fn hit_normal(face: u32, k: u32, probe_flat: u32) -> vec3<f32> {
    if (face == HIT_FACE_BOUNDARY) {
        return -normalize(nonzero(slot_direction(k, probe_flat)));
    }
    let axis = face >> 1u;
    // The low bit is "the normal points along +axis": code 0 is -X, code 1 is +X, and so on.
    let sign = select(-1.0, 1.0, (face & 1u) == 1u);
    return vec3<f32>(
        select(0.0, sign, axis == 0u),
        select(0.0, sign, axis == 1u),
        select(0.0, sign, axis == 2u),
    );
}

// The cell a packed word names, un-flattened through the grid's own `x + e.x * (y + e.y * z)`.
fn unpack_cell(word: u32, extent: vec3<u32>) -> vec3<i32> {
    let flat = word & ((1u << HIT_FACE_SHIFT) - 1u);
    let plane = extent.x * extent.y;
    return vec3<i32>(
        i32(flat % extent.x),
        i32((flat / extent.x) % extent.y),
        i32(flat / plane),
    );
}

// A verbatim copy of `snippets/lights.wgsl`'s pair, pinned by a drift test in `gi_bake.rs`.
// A spot's cone factor for the surface-to-light unit vector `l`: 1 inside the inner cone, a Hermite
// ramp between, and an exact 0.0 at or outside the outer cone (which is what keeps a conservatively
// over-filed spot a `+0.0`). Written out rather than `smoothstep` so a hard edge
// (`cos_inner == cos_outer`) never divides by zero, and a NaN `l` yields 0.
fn spot_cone(light: Light, l: vec3<f32>) -> f32 {
    let cos_angle = dot(-l, light.axis.xyz);
    let cos_outer = light.axis.w;
    let cos_inner = light.color.w;
    if (!(cos_angle > cos_outer)) {
        return 0.0;
    }
    if (cos_angle >= cos_inner) {
        return 1.0;
    }
    let t = (cos_angle - cos_outer) / (cos_inner - cos_outer);
    return t * t * (3.0 - 2.0 * t);
}

// The factor both lit loops multiply into a light's colour **first**: an exact 1.0 for a point light
// (`axis.w < -1.5`), so `color * 1.0` is bit-identical and every later product, rounding and
// contraction is the point-only shader's; a spot's cone factor otherwise.
fn spot_factor(light: Light, l: vec3<f32>) -> f32 {
    if (light.axis.w < -1.5) {
        return 1.0;
    }
    return spot_cone(light, l);
}

// Direct light the marked lights deposit on `cell`'s `n`-facing surface, times that surface's albedo.
//
// The per-light arithmetic is `gi_bake.wgsl`'s `direct_at`, verbatim — premultiplied colour, the
// `max(range, 1e-3)` floor, the hard zero at range — never re-derived, because the two halves of one
// bounce term disagreeing about what a light does at 0.9 of its range is a seam nobody would find.
// The loop walks the shaded cell's *bin slice*: a light the bin excludes is out of range of every
// point in that cell, so its `atten` is exactly 0.0 and its term exactly `+0.0`, and dropping an
// exact `+0.0` from an accumulator that is a sum of non-negatives leaves every partial sum
// bit-identical (the culled-vs-degenerate oracle is what says so).
//
// No shadow rays and no sun: the sun is always static, and a local light's occlusion at this scale
// is what the cached hit already answered — for spots too (a spot's `shadow` gates nothing here).
// The cone factor follows `a * color`, so for a point the `* 1.0` keeps every bit of its product.
fn outgoing_at(cell: vec3<i32>, n: vec3<f32>) -> vec3<f32> {
    let world = cell_center(cell, inject_params.grid);
    let a = textureLoad(inject_albedo, cell, 0).rgb;
    var acc = vec3<f32>(0.0);

    let slice = inject_bin_table[bin_cell_of(world, inject_params.bin)];
    for (var i = 0u; i < slice.y; i = i + 1u) {
        let light = inject_light_list[inject_bin_indices[slice.x + i]];
        let to_light = light.position.xyz - world;
        let dist = length(to_light);
        let range = max(light.position.w, 1e-3);
        let atten = clamp(1.0 - dist / range, 0.0, 1.0);
        let l = to_light / max(dist, 1e-6);
        let ndl = max(dot(n, l), 0.0);
        acc = acc + a * light.color.rgb * spot_factor(light, l) * ndl * atten * atten;
    }
    return acc;
}

@compute @workgroup_size(4, 4, 4)
fn inject(@builtin(global_invocation_id) gid: vec3<u32>) {
    if (any(gid >= inject_params.counts.xyz)) {
        return;
    }

    let extent = vec3<u32>(textureDimensions(inject_albedo));
    // The cache's flat order is the probe volumes' own: `x + count.x * (y + count.y * z)`.
    let probe_flat = gid.x + inject_params.counts.x * (gid.y + inject_params.counts.y * gid.z);
    let base = probe_flat * HIT_RAYS;

    var acc = vec3<f32>(0.0);
    var l1 = vec3<f32>(0.0);
    for (var k = 0u; k < HIT_RAYS; k = k + 1u) {
        let word = inject_hit_cache[base + k];
        let face = word >> HIT_FACE_SHIFT;
        if (face == HIT_FACE_ESCAPED) {
            continue;
        }
        let radiance = outgoing_at(unpack_cell(word, extent), hit_normal(face, k, probe_flat));
        acc = acc + radiance;
        l1 = l1 + dot(radiance, vec3<f32>(0.2126, 0.7152, 0.0722))
            * slot_direction(k, probe_flat);
    }

    // `(1/HIT_RAYS) Σ L` — the static DC term's own estimator over HIT_RAYS of its directions, so `dyn × diffuse`
    // composes with `irradiance × diffuse` and with the baked `bounce × diffuse` unit for unit.
    textureStore(dyn_out, vec3<i32>(gid), vec4<f32>(acc / f32(HIT_RAYS), 0.0));
    textureStore(dyn_l1_out, vec3<i32>(gid), vec4<f32>(3.0 * l1 / f32(HIT_RAYS), 0.0));
}

// The wall-aware 3x3x3 tent filter over the injected volume, `gi_bake.wgsl`'s `smooth_probes` weights
// and normalisation verbatim so the dynamic and the static halves of one bounce term are smoothed
// alike. The leak control is the bake's own mask. Run twice per frame, ping-ponging through a scratch
// volume.
@compute @workgroup_size(4, 4, 4)
fn smooth_probes(@builtin(global_invocation_id) gid: vec3<u32>) {
    if (any(gid >= inject_params.counts.xyz)) {
        return;
    }

    let me = vec3<i32>(gid);
    let mask = inject_reach[gid.x + inject_params.counts.x * (gid.y + inject_params.counts.y * gid.z)];
    var sum = vec3<f32>(0.0);
    var sum_l1 = vec3<f32>(0.0);
    var total = 0.0;
    for (var dz = -1; dz <= 1; dz = dz + 1) {
        for (var dy = -1; dy <= 1; dy = dy + 1) {
            for (var dx = -1; dx <= 1; dx = dx + 1) {
                if ((mask & (1u << u32((dx + 1) + 3 * (dy + 1) + 9 * (dz + 1)))) == 0u) {
                    continue;
                }
                let w = f32((2 - abs(dx)) * (2 - abs(dy)) * (2 - abs(dz)));
                total = total + w;
                sum = sum + w * textureLoad(filter_dyn_in, me + vec3<i32>(dx, dy, dz), 0).rgb;
                sum_l1 = sum_l1 + w * textureLoad(filter_dyn_l1_in, me + vec3<i32>(dx, dy, dz), 0).rgb;
            }
        }
    }
    textureStore(dyn_out, me, vec4<f32>(sum / total, 0.0));
    textureStore(dyn_l1_out, me, vec4<f32>(sum_l1 / total, 0.0));
}
