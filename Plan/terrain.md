# Plan: Terrain — one height grid for drawing, collision, navigation and surface tags

> Status: **T0–T5 built (2026-12-10), mechanized-complete (T2b built, T2c not needed); owed: the owner look; the M4 golden, cross-arch canary and budget twins; request 0004's close-out in the game's repo and the game's re-look.** Design settled with the owner on 2026-12-06.
> Driven by an external game's request 0004. Sibling plans: `Plan/scatter.md` (grass, trees, rocks on
> the ground) and `Plan/water.md` (the water surface). Current-code facts were read from the tree on
> that date; re-grep the file pointers before editing.

## Problem

A game with open ground (hills, a river valley, roads) has no ground type. Today a height grid exists
only as an inline `Shape::Heightfield` collider (`crates/ludion-spatial/src/collider.rs`), with no
drawing, no layers, no nav test and no measurement at large sizes. The request asks for one 1 km
river valley with hills and two crossings, where the drawn ground, the collided ground, the nav
grid and the surface tag all read the same height source.

**Rule for the whole arc:** solutions are generic, fit for most games, without over-extending.

**Non-goal: a streamed open world.** One terrain is one bounded grid held in memory. A world that
streams in tiles would be a different terrain type with its own plan.

## What exists (2026-12-06)

- Collision: `Shape::Heightfield` inline in the scene, parry `HeightField`, no size cap, per-cell
  tags via `SurfaceTag.cells`. Parry treats `scale` as total extent centred on the origin. The motor
  sends height grids through parry unclipped (`docs/motor.md`). No measurement at large sizes.
- Nav: a ray-cast down-walk per column from static colliders (`crates/ludion-engine/src/nav.rs`),
  limit 4,194,304 columns (L4032), derived and unhashed, no disk cache. No nav test uses a height grid.
- Kinds: one table, `ludion_scene::KINDS`. `ludion-texgen` already decodes 16-bit PNG to f32.
- Renderer: clustered forward; one bind group of five maps per mesh asset; no material texture
  arrays, triplanar or UV tiling; the 224-byte mesh instance has no free lane.
- Limits are pinned to the WebGPU floor plus raises (21 sampled textures per stage; 256 array layers).

## Decisions

1. **A height grid, one height per point, fixed during play.** It is the cheapest representation that
   collides, navigates and draws from one array. Overhangs, caves and bridges are separate meshes.
2. **The source is a text recipe, `kind: terrain`** (Pillar 4: text is the truth). It holds `size`,
   `spacing`, named `paths`, a `heights` step list, material `layers`, `scatter` (see
   `Plan/scatter.md`) and a `far` ring. Steps: noise (smooth, ridged), image (one optional 16-bit
   PNG), hill or dip stamp, flat pad, cut or raise along a path, smooth, clamp, slope relax; any step
   takes a mask. No water erosion. A step list diffs minimally and an agent edits it without a
   painting tool.
3. **Named paths** (river, road, clearing) are shared by the cut step, the water surface and scatter
   rules, so a river is defined once and the bed, the water and the reed rule cannot disagree.
4. **Size: 1 km walkable at 1 m spacing is the design case; the limit is 4097 points per side; one
   terrain per scene.** One per scene keeps the world placement, the nav grid and the pick path
   unambiguous; a second is an L-code error.
5. **A coarse far ring is drawn only** (ground and layers; no scatter, collision or nav). It hides the
   edge of the world at a small cost and cannot affect the simulation.
6. **Heights bake at load, bit-identical on Windows and macOS** (engine maths through
   `ludion_core::math` only), parallel through `ludion_core::par` and thread-count invariant. The
   bake is cached by content (document plus image bytes) in a derived, ignored file, and
   `ludion export` ships the baked grid so the player never bakes. Bit-identity is pinned by a
   cross-arch hash test like `WorldHash` (`dev-docs/determinism.md`). Bake target 1 s for 1 km on
   the RTX 3090, a goal with no fix step.
7. **Layers: up to 8, each with an inline `material:` block** using the mesh material fields
   (textures optional, flat colour otherwise); no material-file kind exists. *Provisional, owner to
   confirm (2026-12-07).*
   Placed by rules (slope, height, noise, path distance) with optional painted weight images that
   override. Steep layers may use a projection that does not stretch. Layer textures bind as arrays,
   so one texture size per terrain (L-code on mismatch); the 8-layer cap stays inside the 21-texture
   budget.
8. **A cell's surface tag is its strongest layer**, so footsteps and friction follow what is drawn.
9. **One `Terrain` component** gives drawing, collision, nav, surface tags and edge walls. Invisible
   walls at the walkable edge by default, with a switch (`edge_walls: false`). The collision grid is
   built from the baked heights, not an inline list, placed by the document's size.
10. **Water in the simulation ships with terrain**: `water_depth_at(x, z)` from path water levels and
    the baked bed, and a per-class deepest-water limit in the nav config so fords walk and deep water
    does not. Slowing and sounds are game rules. The drawn surface is `Plan/water.md`.
11. **The ground casts shadows at coarse detail, with a switch**, since cascade passes dominate
    ground cost.
12. **The ground feeds the light bake** where a light volume overlaps it, by each layer's mean colour.
13. **Tools:** `ludion terrain check`, `stats`, `map` (top-down pictures of height, slope, layers,
    walkable ground per nav class, water depth, scatter density) and `probe x z`, plus a protocol
    query for the point sample. They give an agent the ground without a screen (North Star).
14. **Drawn and collided heights agree.** The drawn nearest level uses parry's cell diagonal; a test
    compares the CPU mirror of the vertex maths with the baked heights.
15. **Budgets:** design target about 1.0 ms of ground at 1080p on the M4; pinned from measurement
    (`dev-docs/budget-files.md`), provisional until the owner confirms. It must run correctly on iOS;
    there is no iOS budget.
16. **Owner looks:** one owner look per feature, owed and not blocking the next feature. The crowd
    result is not part of acceptance.

## Waves

- **T0 — measure a 1025 x 1025 grid.** RTX 3090, release build, the same thread count for both arms,
  through the existing inline collider (hills, a river cut). Motor: 2,000 motors walking, tick
  median against the same crowd on a flat box floor. Nav: full build at 1 m cells and a region
  rebuild. Ray casts and `surface_under`: spot cost. Numbers go in Status. Thresholds: motor +0.5 ms
  median triggers T2b; a nav full build over 2 s triggers T2c; mark either done-as-not-needed if under.
- **T1 — the document and the bake.** New crate `ludion-terrain` (no wgpu, sim-side determinism
  rules). `kind: terrain` in `KINDS`; parse, canonical write, schema; the step set; validation with
  new `L####` codes and JSON Pointer paths (bad size, over 4097 per side, unknown path name, missing
  image, bad mask); parallel bake and the cross-arch hash test; the content cache (ignored in both
  ignore files); `ludion terrain check`; `ludion docs terrain-format`; a dev-doc for the crate.
- **T2 — terrain in the simulation.** `Terrain { source }`; a second terrain refused; the parry grid
  from baked heights; surface tags from the strongest layer (the CPU rule evaluator lands here); edge
  walls; `water_depth_at` and the nav limit. Tests: physics ray and nav floor agree with the baked
  height; a ford is walkable and the deep river is not; a bridge deck over the river is a second
  floor layer; a screen pick (`camera_ray` then `ray_cast` with `only_fixed()`) lands on a hill, with
  a runnable example joining the calls. Snapshot and restore: the grid is derived from the document,
  not stored; restore keeps nav when the document hash is unchanged.
- **T2b (only if T0's motor threshold is crossed) — exact motor maths on a height grid.** Capsule
  against height-grid cells as analytic contact and cast in the motor solve, following the
  capsule-on-box precedent. Re-record the engine's motor replays that move, on the 3090; re-measure.
- **T2c (only if T0's nav threshold is crossed) — faster nav build.** Sample terrain columns straight
  from the baked grid (other statics still by ray casts), or a nav cache keyed by content; pick by
  measurement and record why here. A test compares the result with the ray-cast grid.
- **T3 — draw the ground.** A terrain draw path separate from the mesh instance path: heights and
  normals as textures, a patch grid with levels of detail that morph in the vertex shader (no cracks,
  no pops). Passes: `scene`, `prepass`, `shadow` at a coarse level, decal receivers, secondary views.
  Works without `INDIRECT_FIRST_INSTANCE` and inside the WebGPU floor. `--dump-graph` and
  `--dump-timings` show it. Test: drawn height agrees with baked height.
- **T4 — ground layers.** Layers with inline `material:` blocks; the rule evaluator bakes weight maps with the
  heights, painted PNGs override, weights normalise; texture arrays with cook support (BC7, ASTC);
  per-layer tiling and the non-stretch projection; blending through the normal lighting path
  (shadows, GI, probes, fog, rain wetness); the GI bake input.
- **T5 — far ring, export, tools, close.** The far ring; `ludion export` packs the baked grid; hot
  reload re-bakes and rebuilds physics and nav under `ludion dev`; `ludion terrain stats`, `map`,
  `probe` and the protocol point sample (schema hash moves); `ludion docs terrain` with a runnable
  example; a gallery scene (about 1 km, hills, a river bed, 4 or more blended layers); Windows
  golden blessed on the 3090 (announced), macOS golden owed to the M4; pinned budget file; full
  `check.mjs`; the owner look recorded as owed; request 0004 close-out in the external game's repo.

## Acceptance (request 0004)

- A 1 km river valley with hills and two crossings.
- One height source drawn, collided and navigated.
- 100-soldier units walk across slopes and over bridges; the bridge deck is a second floor layer.
- A screen pick lands on a hill.
- The nav build time and the frame cost are stated on the RTX 3090.

## Risks

- Layer textures as arrays need one size per terrain and array support in the cook path.
- The drawn nearest level must use parry's cell diagonal, or drawn and collided heights differ.
- Parry's `HeightField` and the motor at 1025² are unmeasured; T0 exists for that.
- New components move the component schema snapshot; check which goldens and replays move, and
  re-record last.

## Left out

Each returns when its trigger fires.

- **Editor brushes** — a level designer asks to paint heights or layers by hand.
- **Water erosion** — a recipe that cannot make convincing valleys with cut paths and ridged noise.
- **Holes in the ground** — a game needs a cave mouth or a pit in the grid, not a mesh over it.
- **Several terrains per scene** — a game needs two disjoint maps in one scene.
- **Runtime digging** — a game changes the ground during play (it would also make heights hashed state).
- **Streamed open world** — a game needs more than 4097 points per side; a different terrain type.

## Status

**T0 measured (2026-12-07, RTX 3090 box, 5950X, release, `sim.threads` 8 for motor, nav and query arms; motor also at 1 thread; both grounds at the same count).** 1025 x 1025 inline `Shape::Heightfield` at 1 m (hills and a river cut) against a flat box floor of the same extent; harness `crates/ludion-engine/tests/terrain_t0_bench.rs` (`terrain_t0`, ignored).

| metric | terrain | flat | delta |
|---|---|---|---|
| motor system median, 2,000 motors, 8 threads | 23.1 ms | 6.6 ms | +16.6 ms |
| motor system median, 1 thread | 131.9 ms | 12.4 ms | +119.5 ms |
| whole tick median, 8 threads | 26.5 ms | 8.7 ms | +17.8 ms |
| nav cold first build (1024 x 1024 columns) | 362 ms | 309 ms | +53 ms |
| nav full rebuild median | 364 ms | 316 ms | +47 ms |
| nav region rebuild median | 128 ms | 119 ms | +9 ms |
| `ray_cast` vertical / oblique | 0.38 / 0.53 µs | 0.15 / 0.15 µs | |
| `surface_under` | 0.36 µs | 0.15 µs | |
| `world_hash` (outside the tick) | 71.6 ms | 4.1 ms | |

- **T2b triggered:** the motor delta (+16.6 ms median) crosses the +0.5 ms threshold; the motor sends every capsule through parry's general height-grid path while the flat arm takes the exact capsule-on-box path.
- **T2c not needed:** a full nav build of 364 ms is under the 2 s threshold.
- **T2 requirement:** the parry grid is derived from the document at load and must not be a hashed component (hashing a 1M-height inline collider costs 72 ms); the world hash covers the terrain document's content hash instead.

**T2b built (2026-12-08, RTX 3090 box, 5950X, release, same thread counts as T0).** (measured beside a foreign test run; noisy) The motor answers a capsule or ball against heightfield triangles in closed form (`motor/capsule_grid.rs`); casts over 256 cells fall back to parry.

| metric | terrain | flat | delta |
|---|---|---|---|
| motor system median, 2,000 motors, 8 threads | 8.8 ms | 7.1 ms | +1.7 ms |
| motor system median, 1 thread | 21.4 ms | 12.9 ms | +8.4 ms |
| whole tick median, 8 threads | 12.0 ms | 9.5 ms | +2.5 ms |

The 8-thread motor delta fell from T0's +16.6 ms to +1.68 ms. That residual remains over the +0.5 ms trigger; its profile follows.

**T2b profiled (2026-12-08, RTX 3090 box, `--features physics-profiler` split in `terrain_t0_bench.rs`).** A motor's solve makes the same queries on terrain as on the flat box (2 depenetration contacts, 2 refine contacts, 2 slide casts, 1 probe cast, 1 downward ray); the residual is per-query cost, about 360–580 ns more per grid contact or cast (1 thread). Exact lower-bound culling in `capsule_grid` (bit-identical to the unculled loop, asserted by both parity fuzzes) halves the triangles evaluated but barely moves those times, leaving the motor median delta at +1.6 ms at 8 threads and +8.0 ms at 1 thread, still over the +0.5 ms trigger. How the per-query time divides between enumerating the cells' triangles, the bounds and the closed form is not measured. The +1.62 ms per 2,000 motors at 8 threads is accepted for now (Driver, 2026-12-08). Queued: a microbench of that split, then our own grid walk replacing parry's per-query triangle enumeration.

**T2b microbench (2026-12-08, RTX 3090 box, `grid_bench` in `ludion-physics`, 257² T0 hills, motor-shaped capsules).** Parry's triangle enumeration costs about 55 ns per grid query; the rest of each query's terrain cost is the closed form per evaluated triangle, about 150 ns per triangle in a cast and 85 ns in a refine contact, with about 5.8 triangles per query on 1 m cells. Building our own grid walk would therefore save little and was dropped. The triangle cull now runs only in the depenetration contact, the one query where it pays (1.1 of 5 triangles evaluated, 487 to 337 ns), and a wide cast starting within `CAST_TOLERANCE` hits at 0 like a narrow one. The T0 re-measure gives a motor median delta of +1.62 ms at 8 threads and +7.48 ms at 1 thread, accepted for now (Driver, 2026-12-08). A cheaper cast kernel for upright capsules is held until the external game measures its crowd on the RTX 3090.

**T1 built (2026-12-07).** `crates/ludion-terrain` (`kind: terrain`: parse, canonical write, schema, validation `L1774`–`L1778`; the eight height ops and the mask vocabulary; a deterministic, thread-count-invariant bake into `HeightGrid`; a content-keyed disk cache under `.ludion/terrain` with `BAKE_VERSION`). The cross-arch canary (`baked_heights_hash_is_the_cross_arch_canary`) is pinned on Windows; its macOS run on the M4 is owed. A 1025 x 1025 bake has a median of 56 ms at 8 threads on the RTX 3090 box. `ludion terrain check` bakes, reports the height range and cache hit or miss; `check-scene` routes the kind to parse plus file check. Topics `ludion docs terrain-format`, `ludion devdocs ludion-terrain`; example `examples/terrain/valley.terrain.yaml`.

Terrain does not cast spot/point shadows; trigger: a game needs a lamp occluded by a hill.

- The far ring receives sun shadows only; far casters wait for a low sun showing unshadowed ring hills in the T5 look.

**T2a built.** The `Terrain { source, edge_walls }` component: one static height-field body per scene from the baked grid, four edge walls (on by default), per-cell surfaces from the strongest layer (decision 8), the engine's baking loader, the `terrain` world-hash digest (the document's content key; absent without a terrain) and codes `L1779`–`L1781` at run time and in `check-scene`.

- **Follow-up — the physics blob carries the heightfield** (~4 MB raw per 1025² grid, base64 in the snapshot). Stripping it costs a `PHYSICS_BLOB_VERSION` bump and a re-record of every committed replay.

D6a: the extract draws the scene's `Terrain` from the sim's loaded grid (layers flat, far ring), memoized by bake key; `TerrainDraw::with_origin`, `surface_height`; the engine test pins drawn = collided height; example `examples/terrain/valley.yaml`.

D6b: layer maps reach the ground: albedo sRGB, the surface packed from normal, metallic-roughness and occlusion; cooked keys as `ludion sync`; a partial cook falls back per array (L1271); refusals L1850 with a pointer.

D6c: the ground feeds the GI bake by layer mean colour inside the volume's box (meshes win shared cells; no terrain, same signature); a `hierarchy` decal holding the terrain paints it; far pipelines lazy, the shadow shader binds no far data.

D6 review: far twins primed under the reload scope; terrain refusals latched per pointer and bake; a standing L1780 draws no ground; an unloaded Terrain reports L1851.

D7: mesh view and blend twins primed under the reload scope; L1271 names terrain maps; a mid-session sync re-keys the drawn terrain's cooked maps.

**T5 built (2026-12-10).** Far-ring look fixes (Lore 2669): the seam band takes its normal from the drawn height's gradient; a per-patch signed rise lifts only the sun-shadow lookup, so distant ground no longer shadows itself; the valley example has a day sky. `ludion terrain stats|probe|map` and `ludion docs terrain` (2670). `terrain.sample` (2671), schema pending: `#[schemars(skip)]` plus `Command::SCHEMA_PENDING`, folding in at the next owner-approved re-record. `ludion export` ships the baked grid; hot reload re-bakes and rebuilds physics, nav, water and the draw, refused while recording (`L1784`) (2671). Gallery scene `examples/gallery/terrain-valley.yaml` with its Windows golden and `budgets/pinned-rtx3090-terrain.toml`; nav bench `crates/ludion-engine/tests/terrain_nav_bench.rs` with `budgets/pinned-rtx3090-terrain-nav.toml`.

**Request 0004 numbers (2026-12-10, RTX 3090 box, 5950X, release, `sim.threads` 8).** `terrain-valley` is the 1025² gallery scene; `river-valley` is `examples/terrain/river-valley.yaml`, whose units cross by the bridge deck.

| metric | terrain-valley | river-valley |
|---|---|---|
| nav cold first build, grid only | 356 ms | 359 ms |
| nav cold first build, with groups | 605 ms | 475 ms |
| nav full rebuild median | 370 ms | 371 ms |
| nav region rebuild median | 115 ms | 116 ms |
| nav nodes | 1,020,588 | 1,030,232 |
| `nav_update` median (4 units of 100; river-valley 2 units) | 1.23 ms (worst ≤ 9.2) | 1.27 ms (worst ≤ 10.2) |
| `nav_group_step` median | 0.096 ms | 0.052 ms |
| `formation_step` median | 0.116 ms | 0.066 ms |
| `nav_steer` median | 0.349 ms | 0.223 ms |
| tick total median | 1.91 ms | 1.70 ms |
| GPU frame median | 0.518 ms | — |
| GPU `scene` / `prepass` / shadow medians | 0.187 / — / 0.053 ms | — |
| scene load | 545.8 ms | — |

Bake: `bake_timing`'s own 1025² test recipe (neither scene's) has a 63.9 ms median, release, 8 threads (`cargo test -p ludion-terrain --release --test bake_timing -- --ignored --nocapture`); a load that hits the bake cache does not pay it.

Building the shadow rises costs ~62 ms once at load (1025² with its 1 km far ring, release, RTX 3090 box); accepted provisional (Driver, 2026-12-09); cut it only if the external game's step-8 run shows a load hitch.

- **Follow-up — `asset.reload` order:** `commands/asset.rs` returns from the cached-asset branch before the terrain branch, so a PNG that is both a drawn layer map and a sim mask or weight image reloads the draw but never re-bakes the terrain.
- **Follow-up — `plan_start` closure jump:** a blocked anchor node sends the anchor to the newest walkable trail point, which breaks the no-jump rule (`nav_group.rs`).
