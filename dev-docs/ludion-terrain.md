---
description: ludion-terrain: the terrain document, deterministic bake, weights, far grid, cache
---

# ludion-terrain

**Scope:** editing `crates/ludion-terrain/`. The recipe format is `ludion docs terrain-format` (one
owner; not restated here); the CLI verb is `ludion devdocs ludion-cli-verbs`; sim rules are
`ludion devdocs determinism`.

## Layout

- `src/document.rs` — the typed `TerrainDocument` (every optional field an `Option` the writer omits,
  defaults in accessors); `src/validate.rs` — semantic checks, `L1774`–`L1777`; `src/files.rs` —
  `TerrainDocument::files()` and `check_files` (`L1778`); the crate reads no file, callers pass the
  existence test and the byte reader.
- `src/lib.rs` — `parse` (shape, then enum-value hints, then validate), `emit`, `schema`, `check`.
- `src/bake.rs`, `noise.rs`, `mask.rs`, `path.rs` — evaluate `heights` into a `HeightGrid`.
- `src/layers.rs` — `LayerWeights`, `bake_layers`, `SurfaceCells`, `surface_cells`; `src/far.rs` —
  `FarGrid`, `bake_far`; `src/water.rs` — `water_depths`, a depth per grid point from the paths'
  `water`. It is derived at load, in neither the cache entry nor the key; physics carries it as
  `TerrainGrid::water`.
- `src/sample.rs` — `sample_point` and `PointSample` (height, collider-triangle normal, slope,
  layer weights, surface, water at one local point; shared by `ludion terrain probe` and the
  protocol read), and `stats`/`TerrainStats` (`ludion terrain stats`).
- `src/grid.rs` — `HeightGrid`; `src/cache.rs` — `bake_cached`, `Baked` (`grid`, `weights`, `far`,
  `key`, `hit`), `key`, `DIR`, `BAKE_VERSION`.

## Dataflow

`parse` → `validate` → `load_files` (decode every gray PNG the bake reads with `ludion-texgen`;
never a material texture) → `bake_grid` → `HeightGrid` → layer weights and far grid. `bake` reads the
heights files only; the other entry points read the layer rules' images and painted weights too.
`bake_cached` hashes the loaded bytes first, so a hit skips the bake. `HeightGrid` is the seam:
collision, nav, surface tags and drawing read it; its layout is the heightfield shape's (rows along
z, columns along x, centred on the origin). Its heights are an `Arc<[f32]>`, handed out by
`shared_heights()`; the engine's `terrain.rs` loads each document once (`terrain_cache_dir` names the
store) and the physics grid shares those heights.

- `LayerWeights` is one `[u8; 8]` per point, row-major, summing to 255 (all 0 with no layers).
  `SurfaceCells::runs` is physics `CellSurfaces.runs`; `NONE` (255) is past the name table.
- `FarGrid` is a `HeightGrid` and `LayerWeights` over a `Frame::Far`: images stay on the walkable
  square (edge pixels extend), `relax` runs `round(passes × spacing / far spacing)` passes, at least
  1, and a final pass puts the inner points on `walk.sample_bilinear`.
- Bytes, little-endian: `LTHG` (heights); `LTLW`, version, size, layer count, 8 per point; `LTFG`,
  walk extent, heights, weights; the cache entry `<key>.bake` is `LTBK`, heights, weights, far
  (empty without a ring). Nested parts carry a `u64` length.

## Rules

- **Deterministic bake.** Every parallel pass reads one buffer and writes another in fixed 16-row
  chunks through `ludion_core::par`; transcendentals come from `ludion_core::math`. A thread-count
  or platform dependence breaks `the_grid_is_identical_at_any_thread_count` and the cross-arch canary.
- **Noise is a function of world position and seed**, never of grid size. A mask's noise is salted
  by its owner (`MASK_SALT` with the step index, `LAYER_SALT` with the layer index), so a new height
  step never reshuffles a layer.
- **Weight normalisation is integer-exact after the divide** (floor, then largest remainders, ties
  to the lower layer), and surface cells are integer sums.
- **Bump `cache::BAKE_VERSION` whenever bake maths change** (any step, mask, path or noise result,
  or the grid's byte layout). Forgetting serves stale grids from `.ludion/terrain` silently.
- **Validation bounds what the bake can be fed** (`MAX_HEIGHT_METRES`, `MAX_SPAN_METRES`,
  `MAX_SMOOTH_CELLS`, `MIN_SPACING_METRES`, `MAX_SPACING_METRES`, `MAX_PATH_BREADTH_METRES`,
  `MAX_PATH_OVERHANG_METRES`, `MAX_PATH_POINTS`, `MAX_PATH_SAMPLES` and their `MAX_TOTAL_*` pairs in
  `document.rs`; the path limits bound a bake's memory and time), and `bake_loaded` refuses a
  non-finite result after each step, so no grid holds NaN or infinity.
- **Path queries go through `path.rs`'s bucket grid**, built per evaluation over its own extent from
  the reach of its consumers (`reach` in `bake.rs` for height steps, `layer_env` for layer rules).
  `nearest` equals the brute force within that reach and is infinite beyond it, so a new consumer
  must be added to its reach.
- A failed cache write is not an error. A cache entry is a hit only if it parses, matches the
  document's grid, layer count and far ring and holds finite heights; else it is re-baked.

## Gotchas

- `baked_heights_hash_is_the_cross_arch_canary` (`tests/bake.rs`) and
  `layer_weights_and_far_hashes_are_the_cross_arch_canaries` (`tests/layers.rs`) pin pairs
  `(BAKE_VERSION, content hash)`: changing the maths means bumping one and re-pinning the other.
  Their macOS runs on the pinned M4 are owed.
- `HeightGrid::sample` and parry's heightfield differ by about 1 ulp, so a test comparing them uses
  a tolerance (about 1e-4 m, relative), never equality.
- Measured on the RTX 3090 box at 8 threads, a 1025 by 1025 bake has a median of 57 ms
  (`tests/bake_timing.rs`, ignored, release).

## Verify

`node scripts/check.mjs --scope crates/ludion-terrain crates/ludion-cli`; the CLI side is
`cargo nextest run -p ludion-cli --test it -E 'test(/^terrain::/)'`.
