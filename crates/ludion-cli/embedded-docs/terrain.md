---
description: Terrain in a game: the check/stats/probe/map loop, runtime reads, terrain-local coordinates
---

# Terrain

**Scope:** the ground in a game: reading it without a screen, then reading it at runtime. The
`Terrain` component places a `kind: terrain` recipe in a scene; the recipe's fields are
`ludion docs terrain-format`, the crate is `ludion devdocs ludion-terrain`. Runnable:
`cargo run -p ludion --example terrain_pick`; drawn: `examples/gallery/terrain-valley.yaml`.

## The loop

Every verb takes `--json` (one compact object on one line) and `--no-cache`, and bakes through the
same store as a running scene.

1. `ludion terrain check <recipe>`: validate and bake; prints size, extent and height range.
2. `ludion terrain stats <recipe>`: the ground in numbers: mean height, the share of cells per slope
   band (`0-10`, `10-20`, `20-30`, `30-45`, `45-90` degrees), each layer's mean weight, the share of
   cells per surface tag (`(none)` for a layer that names none), the wet fraction and the deepest
   water. Slope bands count both triangles of every cell.
3. `ludion terrain probe <recipe> <x> <z>`: one point: height, unit normal, slope in degrees, layer
   weights, the surface tag and the water depth. It reads the collider's own triangle, so it agrees
   with what physics and `water_depth_at` return. A point outside the extent is `L1782` (both edges are inside); negative
   coordinates work (`probe valley.terrain.yaml -200 150`).
4. `ludion terrain map <recipe> --out <dir> [--layer <l>]... [--scene <scene>] [--stride N]`: top-down
   PNGs, x to the right and **+z up** (image row 0 is the far +z edge, column 0 the near -x edge). One pixel per grid point; the
   default stride keeps the longest side near 1024 px. Layers:
   - `height.png`: grey over the height range;
   - `slope.png`: grey for 0 to 90 degrees;
   - `layers.png`: each layer's `material.color` blended by weight;
   - `water.png`: black dry, blue scaled to the deepest water;
   - `walkable.png`, or `walkable-<class>.png` with nav classes: needs `--scene`; white walkable, red
     too steep, blue too deep.

   `--json` lists the files, the stride and the legend.

Look at the PNGs with an image reader, or `ludion image-stats` them: a map that is one flat colour
means a step did nothing.

## Runtime reads

- **Pick:** a ray against fixed colliders hits the ground on the same grid; `terrain_pick` shows it.
- **Water:** `water_depth_at` gives the depth at a world point; the nav agent's `max_water_depth`
  decides what it wades (`ludion docs nav`).
- **Surface:** a cell carries the `surface` tag of its strongest layer, the tag physics reports.

## Coordinates

`probe` and `map` use **terrain-local** metres: the world position minus the `Terrain` entity's
translation, origin at the grid's centre. `x` is in `[-extent_x/2, extent_x/2]`, `z` likewise: a closed
range, both edges inside (`L1782` outside it). When `(size - 1) % stride != 0`, `map`'s bottom row and
right column are the last sampled points, not the edges. The
`Terrain` entity's rotation and scale are not applied by these verbs.

## Over the wire

`terrain.sample` answers `probe`'s numbers at a **world** `(x, z)`, so a live world needs no recipe
path or offset: `height` is world y, the rest as `probe`. `L1783` without a loaded terrain (a
scene's terrain loads with the scene), `L1782` outside its extent. It is absent from the TS types and
the MCP tools until the next schema re-record folds it in.

```
{"v": 1, "id": 3, "method": "terrain.sample", "params": {"x": 30.0, "z": 60.0}}
```

Reply (`ok`): `{"kind": "terrain_sample", "entity": {"index": 2, "generation": 0}, "height": 0.7,
"normal": [0.0, 1.0, 0.0], "slope_deg": 0.0, "weights": [{"name": "grass", "weight": 255}],
"surface": "grass", "water_depth": 0.3}`; `surface` is omitted when its layer names none.

## Gotchas

- `map --scene` walkability is **ground only**: the scene's `nav:` classes' slope and water limits
  on the collider triangle's normal at each grid point. Headroom, steps, statics and bridges are not modelled; for the real grid use
  `ludion render --debug-draw nav` (`ludion docs debug-draw`).
- Slope, layers and surfaces use the collision triangles, so a map can differ from a bilinear
  reading of the heights.
- Scatter is not read by these verbs.

## Next

- `ludion docs terrain-format` — writing the recipe.
- `ludion docs nav` — the grid built over this ground.
