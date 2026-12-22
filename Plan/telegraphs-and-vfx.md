# Plan: Combat Telegraphs and the VFX Question

> Status: **Wave 1 COMPLETE (2026-08-19).** `GroundMarker` shipped end-to-end: component (registered
> 20th, append-only, semantic validator `L2106` — every shape dimension strictly positive and
> finite, per-field JSON Pointers), extract (`extract_ground_markers` — dimensions × uniform
> `Transform.scale.x` into final world units, rigid model matrix with `GROUND_MARKER_LIFT = 0.01`
> baked into Y, ascending-`EntityId` order; markers deliberately skip `place()` so `render.bounds`
> stays scene-content-only), renderer (`GroundMarkerInstance`, `ground_marker.wgsl` — one branch-free
> rounded-box SDF covering disc and capsule, `fwidth` AA, `QUAD_PAD 1.05`, unlit, alpha-blended,
> `depth_state(false, Less)`, two-sided), gallery example + Windows golden, `docs/components.md`
> entry, `dev-docs/renderer-passes.md` updated.
> **One accepted deviation from this plan's Wave-1 exit wording: there is no `ground_marker` graph
> pass.** Markers draw as one more pipeline *inside* the `scene` pass, between the opaque meshes/sky
> and the sprites — decision 1's own design sentence. A trailing graph pass cannot honor the decided
> draw order: sprites write no depth (`depth_state(false, LessEqual)`), so a later pass would paint
> markers over any sprite standing on them; and the graph derives edges from reads alone (no
> write-after-write ordering). Golden neutrality is therefore *stronger* than the overlay-pass
> precedent: the graph never changes at all (`graph.rs::ground_markers_leave_the_graph_untouched`,
> `dump_graph_snapshot.rs::a_ground_marker_scene_dumps_the_unchanged_minimal_graph`), and an empty
> `ground_markers` binds no pipeline and issues no draw (the sky-triangle inversion). Consequence:
> marker cost is attributed to `scene` in `--dump-timings`/`profile.capture`, like the sky. The GPU
> proof `render.rs::a_ground_marker_draws_bounded_and_occluded` pins SDF-bounded coverage,
> depth-tested-never-written occlusion (byte-identical under a covering slab), and bit-identical
> re-render. Serialization: `shape` is internally tagged (`type: disc` / `type: segment`) — the
> `Projection` precedent for struct-variant enums, not `MeshSource`'s external tagging.
> Decision 6's `[USER CALL]` values shipped as recommended (`GROUND_MARKER_LIFT 0.01`, `fwidth` AA,
> `QUAD_PAD 1.05`). `ground-markers.png` provenance re-blessed on the RTX 3090 2026-09-07 (the laptop
> bytes read SSIM 0.9998 there); macOS bless owed.
> **`GroundMarker.layer` shipped** (an external game's request): markers can draw above a `Tilemap`
> and below sprites; without it, unchanged. `ground-marker-layers` golden owed on both pinned machines.
> **Wave 2's charge line LANDED in the reference game (vigil, 2026-08-20)**: a
> marker-tagged `GroundMarker` `Segment` per winding charger, spawned and reaped by
> a game system with no engine change — decisions 3 and 4 used exactly as designed
> (`Transform.scale` is the wind-up countdown made visible; the color is an authored HDR RGBA
> tunable). The markers are **reconciled**, not owned: they carry no back-reference to their enemy,
> so one cannot outlive the charger that owes it (a component holding an `EntityId` across a snapshot
> was the alternative). Decision 6's values were **not** confirmed by eye there either — the wave was
> verified headlessly, and a golden catches a telegraph only if a charger happens to be
> winding on the golden frame; the confirmation still rides a sitting. The **landing disc** for a
> ranged attack is unbuilt and stays owed to the game's private plan.
> Originally proposed 2026-08-16 from the reference game's design gap analysis (a private plan); that
> game's human-gate sitting is still queued. Engine-side sibling
> of `Plan/sector-state-persistence.md`, `Plan/ui-widgets.md`, `Plan/audio-ambience.md`. Consumed by
> the reference game's private plans (enemy telegraphs, spawner tiers).

## Why

The reference game's design states a transverse rule binding its whole enemy roster: every lethal or
time-stealing attack must be telegraphed, stated once for all archetypes rather than per-enemy. Two of
the prototype archetypes need it directly: a ranged enemy with an arcing/mortar attack and persistent
hazard zones (ground-anchored area markers, not projectile VFX), and a charger, usually with a charge
telegraph (a directional line indicator). The design separately needs its spawners to read at
gameplay distance (a looping idle effect), raising the sibling question of whether it needs a particle
system.
Today the reference game ships zero ground telegraphs — not even for its aura weapon, whose damage radius
has no visual indicator — and the engine
has no primitive for one. Without this plan, every ranged or charging variant reuses an ad-hoc per-enemy
hack or the game's readability rule goes unmet (an unreadable enemy is an unfair enemy).

## What exists today (verified)

**No decals, no particle system**, confirmed reading `crates/ludion-renderer/src/scene.rs` and
grepping the renderer:
- `MeshShape` (`scene.rs:41-51`) is `Cube | Plane | Sphere | Asset(usize)` — no circle/ring/sector
  primitive. `MeshInstance` (`scene.rs:54-81`) draws **opaque, depth-written** geometry
  (`prepass.wgsl:10`: "Opaque meshes only. Sprites, billboards and text are alpha-blended";
  `render.rs:1980`: "meshes (opaque, depth-written), then sprites (alpha, depth-tested), then text").
  `Mesh.color`'s alpha channel is not blended by the mesh pipeline.
- `SpriteInstance` (`scene.rs:83-102`) is the one alpha-blended primitive — textured or plain-white
  tinted quad, billboard or non-billboard (`Sprite.billboard`, `docs/components.md:35`), drawn after
  opaque meshes. This is the brief's "flat plane/non-billboard sprite" option: fine for a solid-color
  rectangle, but a soft-edged circle/ring/sector needs a raster texture per shape+size, or an atlas —
  and the atlas/sprite-sheet pipeline is an explicitly deferred feature
  (`Plan/phase-8-assets-and-sound.md`).
- **Z-fighting is real and unmitigated**: a flat quad coplanar with ground geometry has no
  engine-provided offset today — zero hits grepping for a shared lift/bias convention.
- **Particles (superseded 2026-09-04/05)**: this paragraph originally recorded "no particle
  system" and entity-based `spawn_fragments` gore with a recorded, unfired trigger
  (`Plan/phase-7-designer-flow.md:96`, plus a private plan). The trigger fired:
  `Plan/particles-engine-and-editor.md` shipped `ParticleEmitter` (closed-form, hash-neutral) in W1
  and W3 replaced the fragment gore with `DeathBurst`; decision 7 below records the settlement.
- **Voxel-material caveat** (`docs/materials.md:20-43`): material comes from exactly one of three
  surfaces — `Mesh` fields, a voxel palette entry's own keys, or `.mesh.yaml` per-vertex lists.
  **`Mesh.emissive` is inert on any mesh that authors its own material** (every voxel model, every
  `.mesh.yaml` asset) — it works only on bare `Cube`/`Plane`/`Sphere` primitives with no
  palette/mesh-doc backing. Matters for a voxel spawner model: its glow is set via the
  **palette entry**, not `Mesh.emissive` — the same trap the reference game
  already hit once (hit flash forced onto `Mesh.color`, emissive inert on voxel enemies).
- **Precedent for a conditional pass with zero golden churn**: `Plan/phase-14-ui.md` decision 5 made
  the UI `overlay` pass append only when `RenderScene.ui` is non-empty, so "every existing golden
  keeps the byte-identical 5-pass graph." `graph.rs:896` (`add_external_pass`) and the
  `ui_graph_appends_ldr_and_overlay` test (`graph.rs:1133`) are the implementation; `depth_state(write,
  compare)` (`render.rs:3340`) is the reusable helper every pipeline calls for its depth-stencil
  state — exactly what a new alpha-blended, depth-tested-not-written pipeline needs.
- Diagnostic codes: render domain is `L2xxx` (`codes.rs:7-16`); highest registered is `L2205`, so a
  new semantic validator here takes `L2106` (next free slot after `L2105`).

## Decisions

**1. Ground telegraphs get a small, conditional renderer feature — not a flat-mesh/sprite docs
recipe.** A solid-color `Sprite` quad is expressible today, but a game needs soft circular edges and
*variable* radius/angle per instance (a telegraph fills in as its warmup counts down) — a textured
circle/ring needs N baked PNGs or an atlas (deferred), and pushing the z-fight fix to every call site
replicates a single-right-answer problem per game, the "second way" `CLAUDE.md` warns against. The
winner: a `GroundMarker` component + `RenderScene.ground_markers: Vec<GroundMarkerInstance>` + a
dedicated `ground_marker.wgsl` pipeline computing an analytic SDF in the quad's local UV space (disc:
distance-from-center vs. radius, `fwidth`-based soft edge; segment: a capsule SDF for the charge
line) — no texture, no atlas, radius/length are per-instance floats so "filling in" is a value write,
not a texture swap. Reuses `depth_state(false, Less)` (read-only depth test, occluded by geometry,
occludes nothing) — no new frame-graph machinery, one more pipeline in the existing scene pass.
- **Golden cost**: the pass appends only when `RenderScene.ground_markers` is non-empty — verbatim
  the `overlay`-pass trick (decision 5, phase-14-ui). Every existing golden stays byte-identical.
- **Z-fighting, resolved once**: a fixed, non-authorable world-space Y lift (`GROUND_MARKER_LIFT`,
  e.g. `0.01` units) baked in at extract time — same "one obvious value" shape as `Fade.height_min`'s
  documented default. No scene author picks an offset.
- **Draw order**: meshes (opaque) → **ground_marker** (alpha, depth-tested, not written) → sprites →
  text. Telegraphs sit on the ground and under characters, never occluding a sprite standing on them.
  Amended: a marker keeps this place unless it names a `layer`, which puts it in the sprite order
  (below the sprites and tilemap cells of that layer, after blended meshes and rain).
- **Second-consumer story**: any top-down/third-person action game with ranged or AoE combat needs
  ground indicators — melee ARPGs, tower-defense/RTS range rings, any twin-stick beyond the reference game.

**2. First-wave shape set: Disc and Segment only — Sector/cone and Ring later (Sector shipped; Ring: see decision 9).** Of the reference
game's prototype archetypes, only the charger (charge → **Segment**,
a capsule/rectangle along the charge path) and the ranged enemy (landing point + persistent zone → **Disc**)
attack at range. Ring (an annular boundary, e.g. a future time-bubble edge) and Sector/cone (a true
angular wedge, vs. the design's landing-*point* circle) have no prototype consumer.
`GroundMarkerShape` is an enum, so a later variant touches only the shader's SDF branch, not the pass
wiring or extract integration. **Trigger:** a concrete game enemy variant that needs
one. (Ring's trigger fired: decision 9.)

**3. `GroundMarker` carries static shape parameters only; animation is game-side via
`Transform.scale`.** Mirrors `Sprite`'s convention (`docs/components.md:35`: drawn size × entity
scale) — authored `radius`/`length` is the *maximum* extent, `Transform.scale.x` (uniform) scales it
down, so a warmup fill is a game system decrementing a countdown and writing scale each frame — the
"countdown f32 decremented by `ctx.dt`" idiom already the reference game's only timer convention (no
engine timer/scheduler exists). The component stays a plain, deterministic data bag (contributes to
`WorldHash` like any other), zero animation logic in `ludion-renderer`/`ludion-engine`.

**4. Color/urgency is an authored RGBA the game writes per frame, not an engine ramp.** `color: [f32;
4]`, HDR-capable so a bright telegraph rides the existing bloom pipeline exactly like
`Mesh.emissive` (`docs/materials.md:83-99`). A game ramping alpha/hue as impact nears is a per-frame
write to an existing field — same shape as the shipped hit-flash pattern (`Mesh.color` written each
frame by a game system).

**5. `Mesh.emissive`/palette caveat is a docs note here, not a design change.** `GroundMarker`
instances are always the new analytic primitive, never voxel/mesh-doc-backed, so decision 1's
inertness trap doesn't apply to markers themselves — only when a spawner/enemy *model* wants a glow
(decision 7). Recorded so game consumers don't
rediscover it.

**6. `[USER CALL]` — SDF anti-alias width and the lift constant's exact value are a taste call.**
Recommendation: `fwidth()`-based analytic AA (matches existing shader style) and
`GROUND_MARKER_LIFT = 0.01` world units as a starting point, confirmed at the first wave that renders
a telegraph in anger (likely the reference game's ranged/charger wave), not a dedicated sitting.

**7. Spawner visuals — SETTLED (2026-09-04): the particle trigger fired and shipped.** The
register-by-register design below stands as authored; what fired was clause (b) of the sharpened
trigger — a continuously-emitting, high-count effect that would blow the entity and `WorldHash`
budget if built as individual ECS entities — and that constraint is what chose the shipped design.
`Plan/particles-engine-and-editor.md` W1 (2026-09-04) added `ParticleEmitter` as the registry's 24th
entry with its particles a pure closed-form function of `(emitter, sim time)` evaluated at extract:
never entities, never a pool, so a plume costs one component and no hash surface. W3 (2026-09-05)
landed the consumers — the reference game's entity-based death gore is deleted in favour of a `DeathBurst` ember
burst, and a game system stands one plume beside every spawner.
- **Standard spawner — looping idle effect readable at gameplay distance**: a pulse is a
  `Transform.scale` sinusoid on a voxel model driven by `SimTime`/`FrameIndex` (never wall clock) —
  same idiom as decision 3. Translucent accents map onto `Sprite` (already alpha-blended), not `Mesh`
  (opaque, confirmed above) — a small alpha-tinted quad, scaled up over its early window.
  No emitter needed for a handful of discrete accents per spawner.
- **Architectural top-tier spawner**: a *place* — kit-level
  dressing under the existing voxel-authoring loop, not a rendering feature.
- **Portal/tear tier**: this plan's `ground_marker` pass is
  directly reusable (a large pulsing disc/ring at the base, HDR feeding bloom) plus an
  emissive prop for the vertical tear. Explicitly launch-scale,
  well past the prototype.

### An external game's request 0014

**8. The two-zone wedge.** `Wedge.inner_half_angle_deg: Option<f32>` adds a narrower inner sector reaching
`inner_radius`, tinted by `GroundMarker.inner_color`. Absent, the wedge draws byte-identically (the
single-zone shader path is arithmetically unchanged; goldens do not move).

**9. Ring.** `GroundMarkerShape::Ring { radius, thickness, fill, dashes }`. Decision 2's trigger fired on
the game's noise rings (gdd §4.4) and the ghost footprint (§5.3). `fill` is a fraction of `radius` drawn
at `style.fill_alpha`; `dashes: 0` is solid. A ring on a `DropShadow` is `L2340`.

**10. `GroundMarkerStyle`.** Optional, per-field defaulted: `outline_px 1.5, grid polar|none, grid_px 1.0,
grid_alpha 0.45, interior_alpha 0.06, inner_alpha 0.12, fill_alpha 0.30, flicker 0` — today's wedge
constants, now per instance. Applicability: the wedge reads every field; the ring reads `fill_alpha` and
`flicker`; disc and segment read only `flicker`. Out-of-range values are `L2341`.

**11. Flicker.** Render-only coverage dropout in `[0, 1]`, a per-(pixel, seed) integer hash in the shader;
the seed is an integer mix of `(EntityId, sim tick)` made at extract, masked to 24 bits. It is never
hashed and a replay shows the same pattern (the request asked for a renderer frame index; a sim tick keeps
it deterministic).

**12. The line-of-sight clip (W2, design of record).** A shared `visibility_profile` function (one
filter construction, also used by 0001 sight) casts `bins` rays (8..=512) from the marker apex through
physics and yields a range per bin. The authored component `GroundMarkerClip` sits beside `GroundMarker`
and opts in. **Extract computes the profile** at render time and caches it in the loader's asset cache; the
profile is derived, render-side, never hashed and never snapshotted. (The first draft had a game-scheduled
`ground_marker::clip` system writing a derived component: `ludion render` and the gallery run no game
schedule, so such a system could never be blessed as a golden, and it needed a restore gap and a
"not scheduled" lint.) The cache key is exact (pose bits, spec, and a fingerprint of the static colliders'
revisions), so a restored run reproduces an uninterrupted one bit for bit; `dynamic: true` never caches.
The renderer reads the profiles from one storage buffer with a per-instance offset, interpolating between
bins; the fill is clipped radially only. The game's answers: flat ground for the slice, a `partial_layers`
form for see-through blockers, binned rays with interpolation. Codes L2342 (clip `bins`/`height`/
`partial_alpha`/layer error, or a clip on a segment or without a `GroundMarker`) and L2343 (clip authored
but the world has no physics, warning). `ground_marker_profile(world, id)` serves game reads, uncached.

**13. Codes.** L2340–L2349 are taken for 0014: L2340 ring invalid, L2341 style invalid; L2342 clip
invalid; L2343 clip with no physics (warning).

### Request 0030

**14. A per-bearing outer radius on the wedge.** `Wedge.outer_profile` is an optional list of outer radii
over bins spaced evenly across the arc, linearly interpolated, which the outline, grid, fill and inner zone
follow. An external game asked for it, to draw a vision cone at the range its sight reaches on each
bearing. The conventions:

- **Storage** is `OuterProfile`, a `[f32; 64]` plus a count, so `GroundMarker` stays `Copy`. In YAML it is a
  list. An absent or empty list is the plain wedge and is omitted when the component serializes. At most 64
  bins; more than 64 entries, or an entry that is non-finite, `<= 0` or above `outer_radius`, is `L2113`
  (no new code; the schema carries no `maxItems`, so the code is reachable).
- **Edge-anchored bins.** The first and last bins sit on the two edges, bin 0 on `-half_angle_deg`
  (local `z < 0`). One entry is a constant. `outer_radius` stays the bound and the quad's size, the grid
  arcs and spoke count keep using it, and `fill` is a fraction of the local reach.
- **A superset shape is accepted:** a dark gap before a lit pool is drawn as covered, since a profile holds
  one radius per bearing.
- **Renderer.** The instance carries a float offset into the existing profile buffer, in the clip lane's
  `y` (`-1` for none), where `[count, radii..]` are packed in world units. The inner zone is cut to the
  profiled shape. The unprofiled shader path is arithmetically unchanged.
- **Collapse rule:** a profile whose every entry is bit-equal to `outer_radius` packs nothing, so it is
  the plain wedge by construction on every GPU.
- **Clip:** a `GroundMarkerClip` casts and caches out to `outer_radius` as before, then takes on each bin
  the nearer of the cast distance and the profiled reach, which `ground_marker_profile` returns too.
- **The reach itself is `perception::zone_reach(world, perceiver, zone, target_class, bins, visibility)
  -> Option<Vec<f32>>`**, so a game need not copy the engine's range rule. It marches each bearing of the
  wedge's bins from the eye in `ZONE_REACH_STEP_M` (0.25 m) steps and keeps the farthest sample in
  range, plus one step, capped at the zone's longest reach, over at most `ZONE_REACH_MAX_STEPS` (4096)
  samples per bearing, so no closure can make it run on. Up to that cap it is a superset at sample
  resolution: a lit feature narrower than a step can fall between samples. It is read-only and hashed
  nowhere. The differences from the external game's request: `zone` is the `u8` index into `Perceiver.sight`; the
  caller supplies the visibility closure; the step is the documented constant; the result is a
  `Vec<f32>` of `bins` reaches, which `OuterProfile::new` takes. It also answers `None` for a zone whose
  longest reach is zero, since a zero entry is not a valid profile.

## Waves

### Wave 1 — `GroundMarker` component, conditional pass, Disc + Segment
- **Engine**: `GroundMarker` component (`shape: GroundMarkerShape { Disc { radius }, Segment {
  length, width } }`, `color: [f32; 4]`, registered in `components.rs` alongside `Sprite`/`Fade`).
  Semantic validation: dimensions must be `> 0` (`L2106`, new). `extract.rs` resolves each marker +
  `Transform` into a `GroundMarkerInstance` (shape, model matrix with `GROUND_MARKER_LIFT` baked in,
  color) appended to `RenderScene.ground_markers`.
- **Renderer**: `GroundMarkerInstance` in `scene.rs`; `ground_marker.wgsl` (instanced quad, SDF
  disc/capsule, `fwidth` soft edge, alpha blend, `depth_state(false, Less)`); pass appended iff
  `RenderScene.ground_markers` is non-empty. One gallery example
  (`examples/gallery/ground-markers.yaml`: a disc and a segment on a flat floor), blessed golden on
  both pinned GPUs.
- **Exit criteria (mechanized)**: extract-determinism test extended to `ground_markers`;
  `--dump-graph` on a marker-free scene shows the unchanged pass list, on the new gallery scene shows
  `ground_marker` between `mesh`/`shadow` and `sprite`; new golden blessed at SSIM 1.0; every
  pre-existing golden byte-identical; `node scripts/check.mjs` green.
- **Human gate**: none to close the wave (docs-example golden gets eyes at bless time); the real look
  gets eyes once the reference game wires a telegraph in anger.

### Wave 2 — game integration (landing disc, charge line)
Lands in the consuming game. A `GroundMarker` entity spawned on
attack windup, `Transform.scale` driven by the existing countdown idiom, despawned on
impact/expiry — no engine change. Exit: behavioral test per attack (telegraph appears N frames before
impact, despawns after) + `WorldHash` determinism preserved. Scoped by
the game's private plan, not scheduled here. **Charge line delivered 2026-08-20**
(see the Status header); the landing disc is still owed.

### Wave — Sector shape (shipped; Ring: an external game's request 0014 W1)
Triggered per decision 2. Adds one `GroundMarkerShape` variant and one SDF branch; no
pass/graph/extract-plumbing change.

*Status (2026-11-18): Sector shipped as `GroundMarkerShape::Wedge`* — a wireframe vision cone (apex
at the origin facing +X, half-angle, outer and inner range arcs, polar grid, a `fill` fraction growing
from the apex), validated by `L2113`, drawn by its own branch in `ground_marker.wgsl`. Its trigger
fired on an external stealth game's vision cones. Not clipped by walls (W2, decision 12). Ring shipped in 0014 W1 (decision 9). The Windows golden `ground-marker-wedge.png` is blessed; **the macOS golden is owed** on
the pinned M4.

### Wave — an external game's request 0014 W1 (shipped 2026-11-18, mechanized)
Everything render-only: the two-zone wedge, `Ring`, `GroundMarker.inner_color` and `style`, flicker, codes
L2340/L2341, `docs/ground-telegraphs.md` sections, the gallery scene `ground-marker-zones` (Windows golden
blessed on the RTX 3090; **the macOS golden is owed** on the M4). `ground-markers` and
`ground-marker-wedge` goldens, `WorldHash`, replays and the protocol schema do not move. Request
differences: `dash: {count}` is `dashes: u32`; the ring's `fill_alpha` field is the `fill` fraction drawn at
`style.fill_alpha`; ring/style get L2340/L2341 rather than extending L2113; the flicker seed is
`(entity, sim tick)`.

### An external game's request 0014 W2 — line-of-sight clip (shipped 2026-11-18, mechanized)
Design of record: decision 12. `GroundMarkerClip`, `visibility_profile`, the extract-time profile and its
exact cache, the profile storage buffer, L2342/L2343, the gallery scene `ground-marker-clip` (Windows
golden blessed on the RTX 3090; **the macOS golden is owed** on the M4). Existing goldens, `WorldHash`,
replays and the protocol schema do not move. Request differences: an extract-time profile instead of a
scheduled system; a separate `GroundMarkerClip` component and no derived component; an exact cache key
instead of an epsilon pose-skip; no `ground_marker_clip` profile key; L2343 repurposed (no physics);
perception shares the function and filter construction but is not rewired to read profiles.

### 0030 W1 — wedge outer profile (shipped 2026-12-01, mechanized)
Design of record: decision 14. `OuterProfile` / `MAX_OUTER_PROFILE`, `GroundMarkerShape::Wedge::outer_profile`
(a breaking change to exhaustive literals of the variant), the `L2113` cases, the packed profile and its
shader path, the clip's nearer-per-bearing clamp, `docs/ground-telegraphs.md`, the gallery scenes
`ground-marker-profile` and `ground-marker-profile-clip` (Windows goldens blessed on the RTX 3090; **the macOS
goldens are owed** on the M4). Existing goldens, `WorldHash`, replays and the protocol schema do not move;
the component schema snapshot does.

## Engine/game boundary

- **`crates/ludion-engine`**: `GroundMarker` component, its semantic validator (`L2106`), extract
  integration.
- **`crates/ludion-renderer`**: `GroundMarkerInstance`, `ground_marker.wgsl`, the conditional pass,
  `GROUND_MARKER_LIFT`.
- **The game**: every telegraph's timing, color ramp, despawn logic; the spawner visuals'
  `Transform.scale` pulsing and voxel-model authoring.
- **Generic second consumer**: any genre with ranged/AoE combat or radius-based abilities (decision
  1) — why the shape lives in `ludion-renderer`, not in a game.

## Deferred / non-goals

- **Ring shape** — shipped (decision 9). Sector shipped (see above).
- **A particle/GPU-emitter system** — trigger unchanged from the two recorded conditions
  (`Plan/phase-7-designer-flow.md:96`, plus a private plan), sharpened in decision 7: a human gate's verdict, or a measured entity/`WorldHash` budget breach from a high-count effect. Neither
  fired.
- **Sprite atlas / sprite-sheet pipeline** — unrelated (the SDF approach sidesteps it); own trigger
  (`Plan/phase-8-assets-and-sound.md`) untouched.
- **A general decal system** (arbitrary projected textures on arbitrary geometry) — **shipped** (an external game's
  request 0012, Lore r1803–r1810; `ludion docs decals`, gallery `decals`). Trigger fired on vertical
  and non-flat needs (painted gap lips, hazard stripes, wear, wet patches, scorch).
  - *Design:* `Decal` is an oriented box projecting along local −Y, with four blend modes (alpha,
    multiply, add, coat), an angle fade, a layer sort key and receiver rules (skinned never; opt-in
    `hierarchy`). It extends 0006's generic projector pass (supersedes 0006's amendment 2), which
    `DropShadow` first used. Lit decals (alpha, coat) shade in a `decals_lit` pass before
    `reflections` and write their painted normal, roughness and F0 so probe, sky and SSR reflect the
    paint (owner ruling). Order decision: lit decals, then multiply and add in `projector`, then every
    drop shadow, with (layer, EntityId) within each group. Rejected: drawing every mode before
    `reflections`, which would leave multiply missing SSR and let add feed it. This deviates from the
    request's single-slot Order paragraph; the orchestrator accepted it.
  - *Status (an external game's request 0032): an `all` decal schedules no `decal_receivers` pass.* The scene pass writes `-roughness` into `scene_normal.a` for a skinned surface (roughness is clamped to [0.045, 1], so the flag is exact); both decal passes read the sign, and every other reader of the alpha (`reflections`, `ssr_trace`, `ssr_blend`, `decal_lit`) takes `abs`. The projector binds the unpainted `scene_normal` beside `lit_normal` (the lit decals blend the copy). The old redraw cost per vertex and fragment, not per instance: it re-skinned every vertex of every visible skinned mesh and ran a fragment shader on every covered fragment with no early depth test. An `Exclude`/`Only` list still redraws exactly its listed meshes. Pixels, goldens, replays and WorldHash do not move. Pinned RTX 3090, horde-500: `decal_receivers` 1.38 ms gone, GPU frame 9.25 to 7.6 ms; gibfest 5.50 to 5.05 ms; decal room bench crowd arm 1.10-1.16 to 0.98-1.10 ms, `receiver_meshes` 600 to 0.
  - *Proposed (an external game's request 0021, owner approval owed): skinned hierarchy receivers.* Ready to build once approved.
    - (i) `Decal.skinned: bool`, default `false`, omitted from canonical text at its default, so scenes and goldens are unchanged. The wire schema hash moves once.
    - (ii) With `receivers: hierarchy`, it admits the hierarchy's skinned meshes. The `extract.rs` `Hierarchy` arm stops filtering `!skinned` when the flag is set.
    - (iii) `skinned: true` with `receivers: all` is an error under the next free code after `L2113` (taken by the `GroundMarker` wedge; confirm free at build), next to `L2106`/`L2112`, raised by `check-scene`. A world decal across a moving crowd would only swim.
    - (iv) The box follows the posed joint through `ParentJoint`. The projector reconstructs the posed depth. Swim near a bending joint is accepted for small marks.
    - (v) The receivers survive `switch_skin_to_ragdoll`, because the skin keeps its id and `Mesh` (`skin_ragdoll.rs`).
    - (vi) Bind-pose projection is deferred until a look test shows swim.
    - (vii) The default ("skinned never") is unchanged.
    - (viii) Acceptance: a 200-hierarchy-decal bench row, and a gallery golden with a scorch on a skinned joint that paints only its character while the clean skinned character stays clean.

## Owner rulings (2026-11-19)

- Accepted. (a) Ring's trigger firing (amends decision 2).
- Accepted. (b) Decision 3's "shape and colour and nothing else" now admits `inner_color` and `style` (W1) and a
  authored `GroundMarkerClip` component (W2).
- Accepted. (c) The engine owning the clip system and the renderer reading a profile buffer (the engine/game
  boundary section).
- Accepted. (d) The Sector wave's "not clipped (follow-up)" becomes W2.
- Accepted. (e) An extract-time profile instead of a scheduled system and a hashed derived component.
- Accepted. (f) `GroundMarkerClip` as its own component.
- Accepted. (g) Perception (0001) shares the function and filter construction but is not rewired to read profiles.

## Risks / open questions

- **`[USER CALL]`** (decision 6): SDF anti-alias width and `GROUND_MARKER_LIFT`'s value —
  recommendation given, confirmed at first real use.
- The Segment/capsule SDF's exact geometry (rounded capsule vs. plain rectangle) is a Wave-1 shader
  detail; either reads fine for a charge line and doesn't affect the component's public shape.
- If the ranged enemy turns out to need an actual traveling wedge/cone (contra this plan's
  reading of the design as a landing-point circle), Ring/Sector's trigger fires immediately at that
  wave — flagged so the game's author checks the design against the final attack
  before assuming Disc suffices.
- Audio telegraphing (a sound cue alongside the visual) is out of scope here —
  `Plan/audio-ambience.md`'s territory if the game's readability rule extends to attack
  telegraphs specifically.
