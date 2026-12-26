# Plan: Weapon trail

> **S1–S4 shipped; the gallery goldens are owed.** Driven by an external game's request 0021: a blade swing needs the
> fading ribbon it sweeps, drawn where the melee sweep hits. Its request 0009 adds the one-point
> ribbon.

## Problem

A fast swing reads as a few disconnected poses at 60 Hz. Particles cannot draw it: they are points
spawned from one transform, and their emitter space is local (`no space: world` stands), so they
neither connect into a band nor stay where the blade was. The game needs a ribbon between two points
on the weapon, each tick's band kept for a short life and fading out.

A second request (an external game's 0009) needs a fading ribbon behind one moving point, staying
where it was emitted. A band needs two sockets, and a particle cannot do it for the reasons above.

## Design decisions

1. **Its own component, not a particle mode.** `Trail` sweeps a band between two points over time;
   a particle emitter spawns independent points. Folding a band into `ParticleEmitter` would add a
   second meaning to every emitter field and a world-space history the particle model does not have
   (Pillar 6, one obvious way per task). Registered opt-in (`register_trail_components`, engine shim
   `ludion_engine::trail::register`), never in `builtin_registry`, so no other world's hash moves. Not
   sim-only: a viewmodel weapon on a presentation entity is a valid host.
2. **Sockets are entity refs.** `tip` and `base` name two entities, normally sockets parented to the
   weapon's joint with `Parent` + `ParentJoint` (the existing socket, validated by `L1318`/`L1319`).
   Any entity with a `Transform` works. No joint names on `Trail`: one way to name a point on a rig.
3. **The sample pose is the melee socket's pose.** Each socket's point is its `world_affine` fold with
   every `ParentJoint` level at the joint's clip pose (`sim_posed_joint`, the `MeleePose::Socket`
   sampler of `Plan/melee-hit-shapes.md` decision 13), the joint's rest pose on any miss (a voxel
   assembly included). It is bit-exact cross-arch, needs no per-call scan of `SkinBone` followers,
   and the trail draws exactly where the melee sweep hits. Cost: `hold` and `SkinBone` followers are
   not applied, as for melee sockets.
4. **Sampled once per tick at the frame boundary.** Host phase, after the audio emitter sync, in
   ascending entity order, at the sim time extract reads for that frame. Samples are stamped with
   gameplay time in Q16 ticks (`GameClock::game_instant`), so slow motion packs samples closer in
   time and the trail stretches, and a held clock pushes nothing newer: the trail freezes.
5. **Drawn only: unhashed, unsnapshotted.** The history is the plain resource `TrailHistory` (one
   ring per trail), excluded from the `WorldHash` and from snapshots like `ResidueStore`. A rebuilt
   world (`scene.load`, `engine.restore`) starts with an empty trail; that is the documented
   behaviour, not a bug. A dead socket or one without `Transform` skips the sample and warns once per
   trail and socket (`L2115`). A presentation cut (`NoInterpolate`, an engine teleport) on the
   trail, its tip or its base, or a `Parent` ancestor of any of them, clears that trail's history
   before the tick's sample: the band restarts at the new position instead of sweeping across the
   jump. The sampler reads the same `snap_set` the blend snaps on, at the boundary of the tick that
   cut, before `before_tick` clears it. Known limit: a teleport by the host or a wire command while
   the sim is paused is cleared before any sample sees it, so the ring bridges the jump for the
   trail's life.
6. **Linear HDR colour and `ParticleBlend`.** Every component colour is linear floats
   (`ParticleEmitter.start_color`); hex lives only in asset documents. Linear allows channels above 1
   for bloom on an additive blade. Blend reuses `ParticleBlend` (`alpha | additive`), one blend
   vocabulary, with a Trail-local default of `additive`. Alpha is at most 1.
7. **Geometry is a pure CPU function in the renderer.** A `TrailStrip` carries raw `TrailPoint`s
   (tip, base, age), newest first, with its gameplay `time`, `life` and `color`; the renderer expands
   it newest to oldest, two vertices per point: every point younger than `life`, then one pair lerped
   to exactly `age == life` against the next older point, so the tail slides off without a pop.
   Alpha is `color.a × (1 − age / life)`. f32 arithmetic only, no transcendentals. Raw points, not
   finished vertices, so present interpolation can re-age and re-clip them (decision 12).
8. **Caps, decimation.** `life` in `(0, 8]` seconds (`L2114` otherwise, with a negative or
   non-finite colour channel, an alpha above 1, or `tip == base`). A ring holds at most 256 samples:
   a full ring drops a quarter of its samples from its older half, one at a time, the one whose
   neighbours are closest in time first (the oldest of equals), and never the two oldest. A long
   `life` at a high tick rate or in slow motion keeps its whole span at a coarser resolution instead
   of popping its tail. A ring keeps samples a tick past `life`, so a present instant a tick early still reaches
   its tail.
9. **Extracted at the tick instant.** `RenderScene::trails` holds one `TrailStrip` per visible
   trail with at least two samples, ascending-`EntityId` order, built inside extract's particles
   span (no new timing site), its ages measured at the tick instant. A `Visibility`-hidden trail
   keeps sampling and draws nothing.
10. **One premultiplied pipeline, after particles and before text.** `trail.wgsl` outputs
    premultiplied colour under the particles' blend; an additive vertex withholds the alpha, so alpha
    and additive trails share one pipeline, one buffer and one draw. `LessEqual` with no depth write,
    two-sided, a non-instanced triangle list (two triangles per consecutive point pair). Drawn in
    `transparents` and in its `transparent_depth` twin, so fog and depth of field see the band at its
    own distance; a trail counts as a `transparent_cover`. No new graph pass. An empty list binds no
    pipeline: a trail-free frame records the pre-trail command stream.
11. **Strips sorted by head depth.** The renderer sorts a copy back-to-front by the view depth of
    each strip's head-pair midpoint, ties by scene order (`total_cmp`, as particles). Two crossing
    bands may composite in the wrong order; a per-triangle sort is not worth its cost for two blades.
12. **The head follows the drawn blade; world camera only.** `BlendData::trails` keys each strip by
    its `Trail` entity (never a shared skin key, so two trails on one character pair correctly).
    `blend` pairs a strip with the previous tick's of the same key: the head pair is
    `lerp(prev head, next head, alpha)`, the alpha the blade is drawn at, and every older point is
    younger by `(1 − alpha)` times the gameplay time between the two strips, so the fade and the tail
    clip are measured from the blended instant. A held clock (no gameplay time between them), a
    snapped key, or an unpaired strip takes the newer tick. A trail on a viewmodel-lens weapon is
    drawn with the world camera, not the lens.
13. **Per-trail medium.** `Trail.medium` (`[0, 1]`, default none meaning `1.0`) scales the medium's
    optical depth to the ribbon, as `Sprite`, `Mesh` and `ParticleEmitter` do; it rides each vertex
    into `transparent_layer`. Out of range is the schema's `L1014`, as for those fields.
14. **One-point mode.** `Trail.base` is optional beside `width`; exactly one of the two is set
    (`L2114` otherwise). `base` sweeps the two-point band; `width` makes a ribbon centred on `tip`
    and facing the camera. One component for both, so sampling, cuts, blend and draw are shared.
15. **Tail colour and width.** `end_color` (absent: the head colour fading to alpha 0) and
    `end_width` (one-point only, default `width`, `0` tapers; `L2114` beside `base`) are linear in
    `age / life`. The tail vertex takes `end_color` exactly.
16. **The `life` cap is 8 s, in both modes.** The ring stays at 256 samples and a full one thins its
    older half (decision 8), keeping its span: 8 s at 60 Hz is 480 ticks, and the older part keeps a
    sample every 3 to 6 ticks.
17. **A jump is cut by `NoInterpolate` only** (the engine's teleport rule, decision 5). No distance
    heuristic guesses it: a fast point and a jump look alike.
18. **Camera-relative CPU expansion.** A point's side is a continuous weighted sum of its own and
    its neighbours' tangent × view products, re-projected to face the eye, so an ill-conditioned
    direction is outweighed rather than switched off. A point borrows a neighbour's side only when
    its sum is nearly zero; a ribbon with none takes the camera's right; each side agrees in sign
    with the one before, so a reversal folds instead of twisting. The expansion uses differences
    only and adds no error of its own. Accepted limit: samples are world f32 (about 1 mm at 10 km,
    4 mm at 50 km), so a sharp HDR edge can shift a few pixels far out.
19. **A one-point sample stores `base = tip`**, so a cut and present interpolation need no second
    code path.

A mark that stays on the ground is a different feature: `Plan/surface-ribbons.md`.

## Phasing

- **S1 — Component, history, geometry:** `Trail`, `L2114`/`L2115`, the posed socket point, the
  frame-boundary sampler into `TrailHistory`, `ribbon`; schema re-pin; unit and engine tests.
- **S2 — Extract and pass:** the strip extracted per tick and blended to the present instant, the
  renderer pass and shaders for both blends.
- **S3 — Example, docs, gallery:** a runnable example, a `ludion docs` topic, a gallery scene and its
  goldens.
- **S4 — One-point trail:** `width`, `end_width`, `end_color`, the 8 s cap, the camera-facing
  expansion, its example, docs and gallery scene.

## Status

- **S1 shipped** — `Trail` (`tip`, `base`, `life`, `color`, `blend`; defaults omitted on write) and
  `register_trail_components`; `L2114` `TRAIL_INVALID`, `L2115` `TRAIL_SOCKET_MISSING`;
  `parent_joint::posed_point`; `trail::sample_trails` at the frame boundary into `TrailHistory`;
  `TrailRing`, `TrailVertex`, `ribbon`. Tests: fade, tail clip at exactly `life`, slow-motion
  stretch, bit-identical output, empty and one-point rings, held clock, cap; one sample per tick, a
  moving socket, a socket on a playing clip equal to the melee probe, hash neutrality, empty after
  restore, a dead socket warning once, an engine without `Trail`, identical rings at 1 and 8
  threads. Component schema snapshot re-blessed (additive). No replay, golden, protocol schema or
  budget moved.
- **S2 shipped** — `TrailStrip` moves to `ludion-renderer`; `RenderScene::trails`; `trail::extract_trails`; `trail_raws`,
  `build_trail_draw`, `ShaderId::Trail` and `trail.wgsl` with its layer twin; the draw in
  `transparents` and `transparent_depth`; `transparent_cover` counts trails; probe capture faces
  strip them. Tests: a strip per visible trail holding its samples, additive by default and
  alpha on request, hidden and trail-free scenes extract none, re-extraction identical; farthest-first
  packing and the triangle-list winding; a trail under fog schedules `transparent_depth`; the same
  tick sequence renders identical screenshot bytes for both blends, and differs from the bare frame.
  No snapshot, golden, replay, protocol schema or budget moved.
- **S2 review fixes shipped** — ring decimation (decision 8), the interpolated head and raw-point
  strips with renderer-side expansion (decisions 7 and 12; `ribbon` and `TrailVertex` gone from
  `ludion-engine`), `Trail.medium` (decision 13). Tests: slow-motion and 240 Hz long-life rings reach
  their tail, deterministic decimation; the geometry tests moved to `ludion-renderer`'s `trail`;
  a half-way blend puts the head exactly between the ticks, alpha 1 and a held clock change
  nothing; medium carried and refused out of range. Component schema snapshot re-blessed (`Trail`
  only). No golden, replay, protocol schema or budget moved.
- **S3 shipped; goldens owed** — the `ludion::trail` facade module; the `weapon_trail` example and
  its test (both blades extract a strip reaching one sample past `life`, slow motion packs more
  points, a rerun is bit-identical, removing the `Trail`s leaves the hash of a world without them:
  the component is hashed, its history is not); the `ludion docs weapon-trails` topic with pointers
  from `particles` and `character-sockets`. Gallery: `examples/gallery/trails/weapon-trail.yaml`, a
  plain-`Parent` sword the golden test's builder swings, rendered at tick 14. It sits outside
  directory discovery (whose built-in registry refuses `Trail` with `L1013`) and its goldens have
  their own root, `examples/gallery/trails/goldens/<os>/`, which skips loudly until blessed; the
  RTX 3090 and M4 blesses are owed. No replay, protocol schema or budget moved.
- **S4 shipped; goldens owed** — `Trail.base` is optional; `width`, `end_width` and `end_color`;
  `life` up to 8 s; `L2114` for neither or both of `base`/`width`, a bad `width` or `end_width`,
  `end_width` beside `base` and a bad `end_color`; `TrailRibbon` on `TrailStrip`, expanded in the
  renderer. Tests cover the band bit-identical against a legacy copy, 50 km, thread counts, rerun,
  hash neutrality, the cut and the large-world ribbon. The `ribbon_trail` example and its test, the
  `ludion docs weapon-trails` topic covering both modes, and the gallery scene
  `examples/gallery/trails/ribbon-trail.yaml`. No replay, protocol schema or budget moved;
  component schema re-blessed (`Trail` only).
  Review fixes: densest-first ring thinning (decision 8), the end-on and reversal handling
  (decision 18), one `L2114` per field pointer, and `exclusiveMinimum` on `width`.
