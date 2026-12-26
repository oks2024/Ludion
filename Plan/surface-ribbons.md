# Plan: Surface ribbons

> **Shipped; the gallery golden and the pinned cost are owed.** Driven by an external game: long-lived
> marks drawn along the ground behind moving bodies, kilometres of them in one session.

## Problem

`Trail` is a band in the air that lives at most 8 s and is rebuilt every frame. A `Decal` marks one
box; a long path would take thousands of them, each a draw with its own seams and overlaps. The game
needs a continuous mark on the surface that stays, is lit like the surface, and costs about the same
whether 500 m or 10 km of it have been laid.

## Design decisions

1. **In the lit decal pass.** The mark must take the lamps, shadows and glints of the surface under
   it, so it re-lights the receiver's pixel with the mesh lighting and its own albedo and roughness.
   It draws before the lit decals. It paints whatever surface lies in the band, so a game needs no
   geometry query and no mesh of the ground.
2. **Mitred segments that own their points.** Each segment owns the half-open wedge between the
   mitre planes of its two ends, so segments never overlap: no dark joint and no gap. Chunks of at
   most 64 segments, none turning 90° or more from its first; a finished chunk never changes and is
   cached on the GPU by its id.
3. **The pixel width is projected through the surface plane.** A box filter one pixel wide across
   the ribbon, measured on the surface along the view ray: a thin or grazing mark is faint and even,
   not dotted.
4. **Whole-ribbon look, per-point strength.** `width`, `color` and `roughness` are read at draw
   time; `strength` and `normal` are stored point by point. The engine casts no ray.
5. **One tick late.** The previous tick's pose is laid, so a mark never leads the interpolated body.
6. **Drawn only.** `SurfaceRibbonHistory` is no `WorldHash` term and is never snapshotted. A seek is
   `clear_ribbon`, `append` and a `NoInterpolate`. Registered opt-in, so no other world's hash
   moves.

## Cut, and the trigger to revisit

- **Texture along the length** (tread, grain): a game whose marks read as flat paint.
- **`life`** (marks that expire by age): a session where `max_length` is not enough of a bound.
- **Fade of the oldest part:** a game where the drop at `max_length` is seen.
- **Head blending** (the newest end reaching the drawn body): a camera close enough that one tick's
  travel behind the contact is seen.

## Status

- **Shipped:** `SurfaceRibbon`, `L2120`, `ludion_engine::surface_ribbon` (sampler, chunks,
  `append`, `clear_ribbon`), the renderer draw and `surface_ribbon.wgsl`, the
  `ludion::surface_ribbon` facade, `ludion docs surface-ribbons`,
  `cargo run -p ludion --example surface_ribbon`, the gallery scene
  `examples/gallery/staged/surface-ribbon.yaml`.
- **Cost, unpinned** (Apple M5, 1080p release, median of 3 alternated runs under load average
  17–34, static marks): no ribbon, 500 m in view, 10 km with the same 500 m in view. Extract 0.030 /
  0.033 / 0.033 ms; whole render including the GPU wait 2.5 / 3.9 / 3.1 ms; `decals_lit` none / 0.46
  / 0.28 ms (spread 0.21–0.65, so 500 m and 10 km do not separate); 20 chunks uploaded once, none
  per frame after. One `append` of 10 km (25 200 points) 0.44 ms, the frame after it 5.8 ms against
  2.2 ms settled.
- **Owed:** the golden's first bless and the cost on both pinned machines.
