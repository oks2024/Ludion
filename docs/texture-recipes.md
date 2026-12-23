---
description: Procedural tileable PBR textures: the kind: texture recipe, the std: library and ludion texture
---

# Texture recipes

**Scope:** writing a `<name>.texture.yaml` recipe and building it into the PBR map set a mesh
consumes, with `ludion texture`. Every op and its fields is `ludion docs texture-ops`; attaching the
maps to a mesh is `ludion docs materials`.

## The loop

1. Write `<name>.texture.yaml` (worked example: `examples/textures/tiles.texture.yaml`).
2. `ludion texture build <file> --size 256` — writes the set to `<name>/` beside the recipe and
   prints the validator lines. `--json` prints one report (`steps` timings, per-map `maps` min/mean/max,
   `validators`, `written`). `--out <dir>` redirects; `--rules <toml>` sets validator bounds.
3. Read the diagnostics and validators, correct the recipe, rebuild. A seam or repetition breach
   that only the seed moves: `ludion texture seeds <file> [--seeds 0..16]` reports each seed's
   validators and the first clean one; `build --seed N --out <dir> --preview` previews it; then set
   `seed:` in the recipe.
4. To judge the material without a human, add `--preview`: it writes a feedback folder,
   `<recipe dir>/.ludion/texture/<stem>/` (ignored by both VCSs; `--preview-out <dir>` moves it,
   `--no-render` skips the GPU render). A moved folder lists what previews wrote there in
   `.ludion-preview.json`; a preview overwrites only those and never writes into another map set. A
   folder with no list that already holds a file of a preview's name is refused whole (`L0030`),
   including one an older version filled: move it aside or pick another. Read it in this order:
   `maps.png` (every map in one sheet), `steps.png` (a thumbnail per named step, to find the step
   that went wrong), `tiling_base_color.png` and `tiling_height.png` (2×2 tiling, where seams and
   repetition show) and `preview.png` (a sphere, a rounded cube and a panel wearing the built set
   under the procedural sky and a key light, full quality). With no GPU adapter the render is
   skipped, not failed. `--json` gains a `feedback` object: the artifact paths, `preview_skipped`
   with the reason when there is no `preview.png`, and `ms` timings.
5. Commit the recipe **and** the `<name>/` set. `ludion texture check <file>` rebuilds at the size in
   `generated.json` and byte-compares the committed set (`L1286` per differing, missing or stray file);
   it writes nothing, so it is the drift gate.
6. To customize an embedded macro: `ludion texture vendor std:cobbles [dest]` copies it out (never
   overwrites); reference the copy by path.

## Format

| key | meaning |
| --- | --- |
| `format: 1`, `kind: texture` | the envelope; a missing or wrong `kind` is a document error |
| `seed` | integer ≥ 0, default 0; every generator's seed is mixed with it |
| `params` | name → number or `"#rrggbb"`; a step field written `$name` takes the value |
| `steps` | name → `{op, fields}`; a DAG, any order, referenced by name |
| `outputs` | map key → step name |

`$param` substitutes literally: there is no arithmetic, so a derived value is a second param. A
sub-recipe's own params are overridden by the referencing step's `params:`.

All images are in **tile units** (0..1) and tileable by construction; a recipe has no pixel size.
Pick the size at build time (`--size`, 8..8192, default 1024).

### Outputs

| key | slot | required | when omitted |
| --- | --- | --- | --- |
| `base_color` | gray or color | yes | |
| `roughness` | gray | yes | |
| `height` | gray | yes | |
| `metallic` | gray | no | 0 |
| `normal` | color | no | `normal_from_height` of `height`, depth 0.05 |
| `occlusion` | gray | no | 1 |
| `emissive` | gray or color | no | no `emissive.png` is written |

### Layers

`op: layer` replaces the `blend` + `mask` chain a map needs for each of several maps. It is one
step that makes `<step>.<map>` steps (`surface.base_color`, `surface.roughness`, ...), each an
ordinary one-image step you name in `outputs:` or any slot.

```yaml
surface:
  op: layer
  base:                      # the maps this step makes, and their bottom value
    base_color: paint
    roughness: rough_paint
    metallic: 0
  layers:                    # bottom to top; a layer sets any of the base maps
    - mask: chips
      base_color: metal      # a step, a number, "#rrggbb" or $param
      roughness: 0.32
      metallic: 1
    - mask: grime
      opacity: 0.65
      base_color: "#14110d"
outputs:
  base_color: surface.base_color
  roughness: surface.roughness
  metallic: surface.metallic
```

Per map the result is exactly the chain `blend(prev, value, mask, mix, opacity)` from `base` through
each layer that sets that map (a literal is a `constant`), so it is bit-identical to the chain it
replaces: the example above stands in for about ten `blend`/`constant` steps (one chain per map,
plus a constant per literal). `normal` and `occlusion`
are not layer maps: derive them from the height and name that step in `outputs:`. Step names may not
contain `.`. A map nothing reads is not evaluated.

### Sub-recipes

`op: recipe` with `path` (relative to the referencing file, or `std:<name>`), `output` (the step to
take), optional `params:` (number, color or `$param` of this recipe), `inputs:` (`<input step of
the sub-recipe>: <step of this recipe>`) and `seed:`. The sub-recipe declares what it receives with
`op: input`. A `std:` recipe may reference only other `std:` recipes and loads no image.

### Outputs on disk

`<name>/` holds PNGs in the order below plus `generated.json` (`generated_by`, `recipe`, `size`,
`maps`): **write-only — never hand-edit the set or the sidecar**, rebuild.

| file | encoding |
| --- | --- |
| `base_color.png` | 8-bit sRGB |
| `metallic_roughness.png` | linear; G = roughness, B = metallic (glTF packing) |
| `normal.png` | linear, tangent space, +Y image-up |
| `occlusion.png` | linear gray |
| `emissive.png` | 8-bit sRGB, only when authored |
| `height.png` | 16-bit linear gray; not a mesh map |

`build` writes over only its own set, and only files the recipe does not read:

- A folder whose `generated.json` records another recipe, or none, is refused (`L0030`). So is a
  recipe that was renamed or moved away from its set.
- Without a `generated.json`, any map already there that differs from the one being built is
  refused, as is an `emissive.png` no sidecar lists (`L0030`): move it aside, or pass `--out`.
- A map or `generated.json` that is also an input of the recipe (an `image` file, a sub-recipe),
  or that cannot be read, is refused (`L1038`).
- A hand-edited map of the recipe's own set is rebuilt. An interrupted build, or a merge conflict
  in `generated.json` that leaves its `recipe` line readable, is finished by building again.

A `.mesh.yaml` references the five PNGs through its `*_texture` fields (`ludion docs materials`).

### The std library

Referenced as `path: std:<name>`. Params list their defaults.

| name | input | params | outputs |
| --- | --- | --- | --- |
| `cobbles` | — | `scale` 6, `gap` 0.04, `bevel` 0.3, `jitter` 0.85, `round` 0 (1 = rounded, facet-free), `round_radius` 0.01 (tile units) | `height`, `mask` (1 on a stone), `stone_id` (random gray per stone) |
| `planks` | — | `columns` 2, `rows` 6 (even if `stagger` > 0), `gap` 0.008 (joint width in tile units; 0 = one board), `bevel` 0.03 (tile units), `stagger` 0.5, `stagger_jitter` 0, `grain_scale` 14 | `boards`, `board_id`, `grain`, `height` |
| `edge_wear` | `height` gray (default 0.5) | `amount` 0.9, `radius` 0.01, `breakup_scale` 8, `breakup` 0.7 | `edges`, `mask` (the one to use) |
| `cavity_grime` | `height` gray (default 0.5) | `amount` 0.9, `radius` 0.03, `breakup_scale` 6 | `cavities`, `occlusion`, `mask` |
| `rust_spots` | — | `coverage` 0.25, `scale` 4, `breakup` 0.06 | `mask`, `pits` |

The macros are style-agnostic masks and layouts; colors, roughness and the look are the consumer's
`colorize`/`levels`/`blend` steps.

### Validators

`build` and `check` measure the evaluated maps (before PNG quantization) and report each. A value
outside its bounds is `L1287` at level `warn` or `L1288` at level `error`; maps are written either
way, and an `error` makes the exit code non-zero.

| validator | measures | default bound | level |
| --- | --- | --- | --- |
| `albedo_out_of_range` | share of base color texels with sRGB luminance outside 30..240 | max 0.02 | warn |
| `metallic_ambiguous` | share of metallic texels strictly between 0.1 and 0.9 | max 0.10 | warn |
| `roughness_mirror` | share of roughness texels below 0.05 | max 0.05 | warn |
| `normal_invalid` | share of normals not unit length (±0.05) or pointing into the surface | max 0 | error |
| `height_range` | height max − min | min 0.05 | warn |
| `seam_base_color` | wrap-edge difference ÷ interior neighbour difference of base color | max 1.5 | warn |
| `seam_height` | same, of height | max 1.5 | warn |
| `repetition_peak` | largest off-centre local maximum of the base color luminance autocorrelation at 64², the smallest of the image's and its two axis-residuals' (a pattern invariant along u or v — grain, board rows — does not count) | max 0.6 | warn |
| `repetition_lowfreq` | variance share of the 4×4 block means of base color (low-frequency energy) | max 0.5 | warn |

A rules TOML (`--rules`) overrides `min`, `max` and `level` field by field: top-level tables for the
project, `[textures."<recipe file>"]` for one recipe.

```toml
albedo_out_of_range = { max = 0.10 }

[textures."tiles.texture.yaml".seam_height]
max = 3.0
level = "error"
```

An unknown validator name or unreadable file is `L1289`.

## Rules

- **Deterministic.** A recipe, its referenced files and a size give the same bytes on any thread
  count and on both pinned OSes. Each size is separately exact: changing `--size` rewrites every map
  and `check` then reports drift — rebuild and commit.
- `L1283` structure: a missing or wrong-typed key, an unknown op or field — the help names the
  nearest valid one. `L1284` data: a value out of range, a gray/color mismatch, a bad size.
  `L1285` graph: a step reference that does not exist, a cycle. `L1286` drift. `ludion explain L1283`
  and the others give the full text.
- `ludion check-scene` on a recipe reports `L0031` (the kind is validated by another verb); use `ludion texture build` to
  validate it.

## Gotchas

- A recipe's step order is irrelevant but its **seed** is not: reusing a sub-recipe twice with the
  same `seed` repeats the same pattern; pass a different `seed:` on each `recipe` step.
- A flat `height` fails `height_range` and gives a flat normal; `levels` a noise up before using it
  as relief.
- `outputs: base_color: surface` on a layer step is `L1285`: name `surface.base_color`.
- Feed `edge_wear`/`cavity_grime` a real height through `inputs:`; unbound they see a flat 0.5 and
  return an empty mask.

## Next

- `ludion docs texture-ops` — every op, field, default and range.
- `ludion docs materials` — attaching the maps to a mesh.
- `ludion docs mesh-editing` — painting a map afterwards.
