# Voxel tooling — detailed models

> Status: **SHIPPED**; the user has not looked at it yet. Everything below is in the tree with its gates
> green. Owed: the user's look at the new default sheet and the worked example, and the editor's live check.
>
> Trigger: the question whether an agent can make a detailed, good-looking voxel model, and what in the
> tools and docs stops it.

## The test and its limits

Two agents without prior context each built a dwarf blacksmith on a grid of about 80 cells a side, with 8
renders each, **one run each**. That is a strong hint, not proof.

- A, with the tools as they were: a 638-line script, about 216k tokens, judged slightly better, crisper
  props (judged by eye by the agent that ran the test, not by the user).
- B, with a throwaway shape and shading library: a 208-line script plus the 267-line library, about 202k
  tokens, close behind and a simpler model.

Both hit the same walls: `iso` showed the back; the preview was flat and small; palettes took linear floats
only, so both first renders came out washed out (four of B's eight renders went on guessing how a colour
would come out); there was no text view of the front (both wrote one, and it caught face, strap and pattern
errors with no render); and the docs steered away from scripts.

## What shipped

- **The default sheet** shows the front in `iso`, lights the model with a small studio (shadowed sun, fill,
  sky, ambient occlusion) and frames each view on what it draws. Goldens re-blessed on both platforms.
- **Close-ups:** `render --model --azimuth/--pitch` and `--focus X,Y,Z:SIZE`.
- **Shapes** (`scripts/voxel/shapes.mjs`): tapered limbs, tubes, rounded solids, smooth joins, `grid.fill`,
  `grid.stamp`, `pruneStrays`.
- **Hex colours and ramps** in voxel and assembly palettes; the editor reads and edits hex.
- **Shading** (`scripts/voxel/shade.mjs`): `Materials` turns one hex into a ramp; `shade` picks each surface
  cell's step; every shape takes `tone`.
- **The worked example** `examples/voxel-gen/smith.voxel.gen.mjs`, drift-gated.
- **`render --model --swatch`** prints what each colour renders as; `--set`/`--sweep` can move a whole ramp.
- **`check-scene --elevation`** prints a model as seen from one side, with `--region` and `--by-ramp`.
- **Shared palettes:** `palette: from` names a `kind: palette` file, for voxel models and assemblies.
- **Docs:** `ludion docs voxel-detail` takes a model from idea to finished script. No topic now tells an
  author to avoid a script for a detailed model.

## Decisions

- **Change the default sheet, do not add a second view.** An agent looks at the default; a better view it
  has to ask for is one it does not see.
- **Shapes and shading live in scripts, not in `voxel apply` ops.** Agents model best in code.
- **A hex colour is kept as the author spelled it.** No existing model changes by a byte.
- **Mesh-to-voxel conversion is left out.** Untested.

## The honest result about the library

A's smith was rewritten over the shipped library: 674 lines against 638. The library made it clearer, not
shorter, and not a better model. What the test supports is that the *looking* tools were missing; it does
not show that the library improves models.

## Candidates, not built

Seeded per-cell noise; "one step lighter" on `Materials`; a stamp at a fixed depth; a preset override per
material; a superellipsoid; `mesh pick`/`apply` at a free angle or focus; yaw labels on a `--look-yaw`
strip.
