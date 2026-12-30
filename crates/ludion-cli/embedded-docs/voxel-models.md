---
description: Index of the ten voxel topics: detail, format, palette, loop, sheets, craft, ops
---

# Voxel models

**Scope:** the index for the voxel family. Each entry below is its own topic; pull the one covering what you are
about to author. The engine-side machinery is `ludion docs engine-guide`'s business, not this page's.

A **voxel model** is a small 3D grid of colored cubes, authored as one strict-YAML file
(`voxels/*.voxel.yaml`) and greedily meshed into ordinary geometry at load. It is a `Mesh.shape`,
not a second render mode. A model too articulated for one grid becomes an **assembly** of parts with
declarative animation clips. Ten topics carry it:

- `ludion docs voxel-detail` — start here for a detailed, good-looking model: from the idea to the
  finished script.
- `ludion docs voxel-format` — the document: glyph slices, orientation, origin and sizing,
  and how a scene references one.
- `ludion docs voxel-palette` — hex and float colours, ramps, material fields, tint and rain.
- `ludion docs voxel-authoring` — the author → check → render loop and the `check-scene` text views.
- `ludion docs voxel-sheets` — the `render --model` contact sheet: views, game rigs, lineups,
  palette sweeps.
- `ludion docs voxel-craft` — what makes a model *read* at game scale once it is valid.
- `ludion docs voxel-ops` — `ludion voxel new/apply/upscale/diff`, for models past hand-editing
  size.
- `ludion docs voxel-generation` — building a model from a committed script, and the drift gate.
- `ludion docs voxel-assemblies` — multi-part models: `kind: assembly`/`kind: part`, pivots, joint
  plugs, the humanoid part convention.
- `ludion docs voxel-animation` — `kind: animation` clips, the `Animation` component, posed sheets.
