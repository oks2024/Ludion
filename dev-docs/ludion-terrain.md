---
description: ludion-terrain: the kind: terrain document, the deterministic height bake, its cache, HeightGrid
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
- `src/grid.rs` — `HeightGrid`; `src/cache.rs` — `bake_cached`, `key`, `DIR`, `BAKE_VERSION`.

## Dataflow

`parse` → `validate` → `load_files` (decode every named gray PNG with `ludion-texgen`) → `bake_loaded`
→ `HeightGrid`. `bake_cached` hashes the loaded bytes first, so a hit costs one file read and skips
the bake. `HeightGrid` is the seam: collision, nav, surface tags and drawing read it and nothing
else; its layout is the heightfield shape's (rows along z, columns along x, centred on the origin).

## Rules

- **Deterministic bake.** Every parallel pass reads one buffer and writes another in fixed 16-row
  chunks through `ludion_core::par`; transcendentals come from `ludion_core::math`. A thread-count
  or platform dependence breaks `the_grid_is_identical_at_any_thread_count` and the cross-arch canary.
- **Noise is a function of world position and seed**, never of grid size.
- **Bump `cache::BAKE_VERSION` whenever bake maths change** (any step, mask, path or noise result,
  or the grid's byte layout). Forgetting serves stale grids from `.ludion/terrain` silently.
- **Validation bounds what the bake can be fed** (`MAX_HEIGHT_METRES`, `MAX_SPAN_METRES`,
  `MAX_SMOOTH_CELLS`, `MIN_SPACING_METRES`, `MAX_SPACING_METRES`, `MAX_PATH_BREADTH_METRES`,
  `MAX_PATH_OVERHANG_METRES`, `MAX_PATH_POINTS`, `MAX_PATH_SAMPLES` and their `MAX_TOTAL_*` pairs in
  `document.rs`; the path limits bound a bake's memory and time), and `bake_loaded` refuses a
  non-finite result after each step, so no grid holds NaN or infinity.
- **Path queries go through `path.rs`'s bucket grid**, built once per path per bake from the reach
  of its height-step consumers (`reach` in `bake.rs`). `nearest` equals the brute force within that
  reach and is infinite beyond it, so a new consumer must be added to `reach`.
- A failed cache write is not an error. A cache file is a hit only if it parses, matches the
  document's size and spacing and holds finite heights; anything else is re-baked and replaced.

## Gotchas

- `baked_heights_hash_is_the_cross_arch_canary` (`tests/bake.rs`) pins the pair `(BAKE_VERSION,
  content hash)`: changing the maths means bumping one and re-pinning the other. Its macOS run on
  the pinned M4 is owed.
- `HeightGrid::sample` and parry's heightfield differ by about 1 ulp, so a test comparing them uses
  a tolerance (about 1e-4 m, relative), never equality.
- Measured on the RTX 3090 box at 8 threads, a 1025 by 1025 bake has a median of 57 ms
  (`tests/bake_timing.rs`, ignored, release).

## Verify

`node scripts/check.mjs --scope crates/ludion-terrain crates/ludion-cli`; the CLI side is
`cargo nextest run -p ludion-cli --test it -E 'test(/^terrain::/)'`.
