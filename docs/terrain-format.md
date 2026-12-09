---
description: The kind: terrain recipe: height steps, paths, masks, layers, scatter, and ludion terrain check
---

# Terrain format

**Scope:** writing a `<name>.terrain.yaml` recipe, the document that bakes into the one height grid
the ground is drawn, collided and navigated from. Worked example: `examples/terrain/valley.terrain.yaml`;
the scene `examples/terrain/river-valley.yaml` has a ford and a bridge to pick against with
`cargo run -p ludion --example terrain_pick`.

## The loop

1. Write the recipe. Paths to PNGs are relative to the recipe's directory
   and may climb with `..` only as far as the project root (`L1778`).
2. `ludion terrain check <file> [--json] [--no-cache]` parses, validates, checks the files exist and
   bakes the grid. It prints the size, spacing, extent, height range, bake time and `cache hit`,
   `miss` or `off`. The store is `<project>/.ludion/terrain` (the nearest directory holding
   `ludion.toml`, else the recipe's directory); a key covers the recipe's canonical text and every
   named file's bytes, so any edit misses. A running scene uses the same store, found the same way
   from the document's directory.
3. `ludion check-scene <file>` is the cheaper pass: validation and file existence, no bake.
4. Read the height range: it shows at once whether a step did nothing or ran away. `ludion terrain
   stats`, `probe` and `map` read the ground further, without a screen (`ludion docs terrain`).

## The grid

`size: [x, z]` grid points per side (2..=4097, `L1774`), `spacing` metres between points
(0.05..=1000, `L1774`). The extent is `(size - 1) * spacing` and the grid is centred on the terrain origin: x right, z forward. Heights
are row-major, rows along z and columns along x (`iz * size_x + ix`). Between points the surface
follows the collision triangle split, not a bilinear blend. A bake is bit-identical on every
platform and thread count, and noise depends on world position only, so the same recipe at another
`size` or `spacing` gives the same ground at the shared points.

## Format

Top level: `format: 1`, `kind: terrain`, `size`, `spacing`, and optional `seed` (the fallback for
every noise), `paths`, `heights`, `layers`, `scatter`, `far`. Unknown keys are errors.

**`paths`** — named polylines (rivers, roads) that steps and masks refer to.

| field | meaning |
| --- | --- |
| `name`, `points` | name; at least two `[x, z]` points, none more than 1000 m outside the terrain (`L1775`); size limits below |
| `width` | full width of the core, metres, > 0 |
| `bank` | falloff each side, metres (default 0); `width + 2 × bank` is at most 10000 (`L1775`) |
| `profile` | `flat`, `round` (default) or `v` |
| `water` | level in metres (within ±10000): one value, or one per point so the surface drops downstream; it gives `water_depth_at` and the nav water rule (`ludion docs nav`) |

A point is under a path's water when it lies within `width / 2 + bank` of the centreline and below
the level there; the depth is the level minus the ground, the deepest path winning.
`water_depth_at` reads the loaded grid, so after a hot reload it can lead the physics body by one
rebuild. Shoreline cells interpolate clamped depths: the depth under-reads at the edge of the reach.

Path limits (`L1774`): at most 1024 points per path and 4096 over all paths; a path's length is at
most 65536 × `spacing`, all paths together at most 262144 × `spacing`.

**`heights`** — steps applied in order; each takes an optional `mask`.

| `op` | fields |
| --- | --- |
| `noise` | `type` (`smooth`, `ridged`), `scale` (first wavelength m), `height` (amplitude m), `octaves` 1..=16 (4), `lacunarity` 1..=4 (2), `gain` in (0, 1] (0.5), `seed` |
| `image` | `file` (16-bit gray PNG stretched over the terrain), `low`, `high` (heights of black, white); added |
| `stamp` | `at`, `radius`, `height` (negative digs); added |
| `pad` | `at`, `size`, `yaw` degrees (0), `level`, `falloff` m (0); sets a level |
| `path` | `path`, `mode` (`cut`, `raise`), `depth`: below the water level when the path has one, else below the ground |
| `smooth` | `radius` m, at most 256 × `spacing` |
| `clamp` | `min`, `max` |
| `relax` | `max_slope` degrees in (0, 90), `passes` 1..=64 (1): erodes steeper slopes |

Bounds (`L1775`): `height`, `low`, `high`, `level`, `depth`, `min`, `max` and water levels are within
±10000 m; a noise `scale` (step or mask), a stamp `radius`, a pad `size` and `falloff`, and a mask
band's `min`, `max` and `fade` are at most 1000000 in magnitude. A
step whose result is not finite is `L1775` at `/heights/N`.

**Masks** — a 0..1 weight, terms multiply. The same shape is a step `mask`, a layer `rule` and a
scatter `rule`. A mask with no term, an unbounded or inverted band, or a slope outside 0..=90 is
`L1776`.

| term | meaning |
| --- | --- |
| `height`, `slope` | `{min, max, fade}`: weight 1 inside, fading to 0 over `fade` outside (metres, degrees) |
| `path` | `{path, min, max, fade}`: distance from that path's edge |
| `noise` | `{scale, threshold, fade, seed}`: 1 where the noise exceeds the threshold |
| `layer` | `{layer, min}`: a ground layer's weight; scatter rules only |
| `image` | a gray PNG read as a weight |
| `invert` | `true` replaces the weight with one minus it |

**`layers`** (at most 8) — `name`, `material`, `rule` (everywhere when absent), `weight` (a painted
PNG that overrides `rule`), `projection` (`top` default, `triplanar`), `tiling` (repeats per metre,
1), `surface` (the physics surface tag). `material:` reuses the mesh material field names:
`color`, `roughness`, `metallic`, `porosity` and the `base_color_texture`,
`metallic_roughness_texture`, `normal_texture`, `occlusion_texture` maps (`{path, scale, strength}`).
The `material:` block is provisional. A grid point's weights are normalised so the layers sum to 1;
a painted `weight` replaces the layer's `rule`, and a point no layer claims goes to the first layer,
so list the base ground first. A grid cell takes the `surface` of its strongest layer over its four
corners (ties to the earlier layer), and none when that layer names none.

**`scatter`** — `name`, `density` per m², `seed`, `rule`, and `kinds`, each `{mesh, weight, scale:
[min, max], tilt 0..=1, collider, range, cast_shadows}`; a collider is `{shape: capsule, radius,
height}` or `{shape: box, size}`.

**`far`** — `{width, spacing}`: the coarse ring beyond the edge, spacing at least the terrain's. Its
grid is centred and covers at least the extent plus 2 × `width` (at most 4097 points per side,
`L1774`); its points inside the walkable edge sit on the walkable ground.

## Rules

- The `Terrain` entity's `Visibility` applies to the ground, its own or a `Parent`'s: `visible: false`
  draws none, `cast_shadows: false` draws ground that casts no sun shadow.
- A name that is empty, duplicated or unknown (a path or layer) is `L1777`, with a nearest-name hint.
- A missing, badly spelled or non-gray-PNG file is `L1778`. A mask term, a size or a value that does
  not hang together is `L1774` or `L1775`. `ludion explain L1774` and the rest print the fix.
- Steps run in document order, each on the result of the one before.

## Gotchas

- The bake is not the drawn terrain: scatter is read by other systems, and `terrain check` reports
  only the height grid, though it bakes the layer weights and the far ring too.

## Next

- `ludion docs terrain` — stats, probe, map; reading the ground at runtime.
- `ludion docs texture-recipes` — procedural ground textures for a layer's maps.
- `ludion docs scene-format` — the scene that holds the terrain.
