---
description: SurfaceRibbon — long-lived marks laid on the ground along an entity's path; fields, seek, cost
---

# Surface ribbons: `SurfaceRibbon`

**Scope:** the opt-in `SurfaceRibbon` component, which lays a mark on the surface along its entity's
path and keeps it: a track, a scorch line, a wake of soot. A fading band in the air is
`ludion docs weapon-trails`; a mark at one spot is `ludion docs decals`.

## The loop

1. **Opt in:** `Engine::builder().components(ludion::surface_ribbon::register)`. Nothing to
   schedule: the engine samples every ribbon once per tick.
2. **Place** a `SurfaceRibbon` on the moving entity itself, usually a child at the contact, on the
   surface. The point laid is the entity's position.
3. **Drive** it from a system: move the body, and write `strength` and `normal` for the point under
   it. The engine casts no ray.
4. **Check and look** through the game's own binary (`cargo run -- --scene <scene> --check-scene`,
   `--render-out mark.png --frames N`). Bare `ludion check-scene`/`render` refuse the scene with
   `L1013`: `SurfaceRibbon` is not a built-in.
5. **Runnable example:** `cargo run -p ludion --example surface_ribbon`, a body whose mark has gaps,
   then a seek that lays it again. Gallery scene: `examples/gallery/staged/surface-ribbon.yaml`.

## Format

```yaml
SurfaceRibbon:        # every field is optional
  width: 0.25         # metres, > 0
  color:              # linear RGBA; block style (a flow list is L1005)
    - 0.02
    - 0.02
    - 0.02
    - 0.8
  roughness: 0.3      # [0, 1]; absent keeps the receiver's
  strength: 1.0       # [0, 1]; 0 lifts the pen
  normal:             # world space
    - 0.0
    - 1.0
    - 0.0
  min_distance: 0.3   # metres between kept points, > 0
  max_length: 5000.0  # metres of path kept, > 0
```

A value out of range is `L2120`, at the field's pointer. `normal` is never refused: a zero or
non-finite one falls back to the last good one.

## Rules

- **Whole ribbon or per point.** `width`, `color` and `roughness` are read when the ribbon is drawn:
  writing one restyles every mark it has laid, so two looks need two ribbons. `strength` and
  `normal` are stored point by point as they are written.
- **Stretches.** A strength above 0 opens a stretch, strength 0 ends it. Both ends fade from 0 over
  one step. `color`'s alpha is the most a mark covers.
- **One tick late.** Each tick lays the previous tick's point, so a mark never runs ahead of a body
  drawn between two ticks. Under a moving body the mark ends one tick's travel behind the contact.
- **Points.** A point is kept `min_distance` or more from the last; a nearer one is drawn as the
  head. The mark is straight between kept points: on a tight curve seen close, lower `min_distance`.
- **Cuts and holds.** `NoInterpolate` or a teleport on the entity or an ancestor, or a move while
  gameplay time is held, ends the stretch where it was. No line crosses a jump.
- **`max_length`.** At least `max_length` is kept, and up to 64 points more: past that the oldest
  part of the mark disappears, in pieces of up to 64 points, without a fade.
- **Lifetime.** Marks go with their entity (despawned, or the component removed).
  `ludion::surface_ribbon::clear_ribbon(world, id)` removes one ribbon's marks, `clear(world)` all
  of them.
- **Drawn only.** The history (`SurfaceRibbonHistory`) is no `WorldHash` term and is never
  snapshotted: it is empty after a scene load and after `engine.restore`.

## Seeking a recording

A game that rewinds or jumps keeps its own `RibbonPoint`s (`position`, `normal`, `strength`), then:

1. `clear_ribbon(world, id)`;
2. `append(world, id, &points)` — keeps every point that moves (`min_distance` does not apply), splits
   stretches at strength 0, and ends the last one;
3. `world.insert(body, NoInterpolate)` on the entity it moved.

Record the points `min_distance` or more apart and the laid marks match the live ones; record every
tick at speed and they are the same path with more points.

## What it looks like

- The mark is lit with the scene: sun and lamps, shadows, ambient, and glints where `roughness` is
  low.
- It paints any surface within 0.10 m above or below its path, so a low unskinned object lying on
  the path is painted too. Skinned meshes are not. A surface turned more than 45° from the stored
  `normal` fades out, gone at 60°.
- Two marks that overlap darken towards the mark's colour, not past it.
- Far away a mark thinner than a pixel is drawn faint, not broken into dots.
- Probe captures do not include marks.

## Cost

On an unpinned Apple M5, release, 1080p, a busy machine (load average 17–34), static marks, median
of 3 alternated runs:

| | 500 m in view | 10 km laid, the same 500 m in view |
| --- | --- | --- |
| `decals_lit` GPU pass | 0.46 ms (0.32–0.65) | 0.28 ms (0.21–0.65) |
| extract | 0.033 ms | 0.033 ms |

The GPU ranges overlap, so no growth with length was measurable. Without a ribbon extract was
0.030 ms.

- A finished piece of a mark is uploaded to the GPU once, then nothing per frame; only the growing
  end is sent each frame. Pieces outside the view are not drawn.
- One `append` of 10 km (25 200 points) took 0.44 ms, and the frame after it rendered in 5.8 ms
  against 2.2 ms settled. Do it at the seek, not every frame.

## Gotchas

- The mark is invisible: the path is more than 0.10 m from the surface. The point laid is the
  entity's position, so a contact at the body's centre height paints nothing.
- `max_length` counts path, not screen, and `append` drops past it too: 10 km of marks needs
  `max_length` above 10000.

## Next

- `ludion docs decals` — a mark at one spot, and textured marks.
- `ludion docs weapon-trails` — a fading band in the air.
- `ludion docs game-clock` — `hold`, during which a ribbon lays nothing.
