---
description: Drawing far from the world origin, what a move costs, and what a second far view shows
---

# Large worlds

**Scope:** drawing a scene kilometres from the world origin. The camera is `ludion docs camera`,
secondary views `ludion docs render-views`, probes `ludion docs reflection-probes`.

## What happens

Nothing to switch on. The engine draws around a **render origin** it picks from the main camera: per
axis, zero while the camera is within 512 m of the world origin, else a multiple of 1024 m that stays
until the camera is 768 m from it. Positions are reduced by it on the CPU, so the GPU works with small
numbers. Windows, streams, screenshots and `ludion render` (views, sweeps and frame strips too) do the
same.

It is drawing only. Coordinates stay `f32` world metres in scene files, code and the protocol, and a
moved origin changes no hash, replay or snapshot.

**How far:** pictures of scenes moved 51 km along x and z, or 10 km up, match the ones at the origin
(local-light and sun shadows, decals, ground markers, fog, sprites and world text, terrain,
skinned characters, particles with trails, probes, GI). Flying across a move at 300 m/s shows no step in the
picture, along x, along y and along two axes at once.

## Cost of a move

The frame on which the origin moves places everything again. Extra milliseconds over a quiet frame,
on an RTX 3090 with a Ryzen 9 5950X, release build, 1080p, median of five runs:

| static entities | 1,000 | 10,000 | 50,000 |
| --- | --- | --- | --- |
| all roots | 0.08 | 1.5 | 19.5 |
| half under rotated parents | 0.29 | 3.9 | 24.7 |

- Probes and GI volumes add nothing: a move bakes and voxelises nothing.
- A quiet frame of 10,000 static roots extracts in the same time near and far (under 0.08 ms).

## Two players far apart

Every view of a frame shares **one** origin, the main camera's. The main view is sharp wherever it
is (measured to 51 km). A `RenderView` far from the main camera is drawn with large numbers. What a second view shows,
against the same camera drawn as the main one (960×540, same machine):

| distance from the main camera | 1 km | 3 km | 10 km | 30 km | 50 km |
| --- | --- | --- | --- | --- | --- |
| position error | 0.06 mm | 0.25 mm | 1 mm | 2 mm | 4 mm |
| position rebuilt from depth, pixels off at 480 rows | 0.8 | 2.4 | 8.7 | 38 | 40 |
| decal edge pixels visibly different | 196 | 428 | 1366 | 4168 | 4996 |
| local-shadow pixels visibly different | 9 | 16 | 54 | 20557 | 9771 |
| fog pixels visibly different | 10 | 17 | 67 | 219 | 192 |
| thin-edge pixels changing per step of a slow pan | 15 | 35 | 128 | 340 | 552 |

"Visibly different" is more than 24 of 255 in a channel. By eye, on still pictures:

- **Decals** have ragged edges from 10 km.
- **Local-light shadows** draw stripes over the ground, faint at 15 km and heavy at 30 km. How bad
  depends on the exact position: at 20 km the same scene is nearly clean.
- **Fog** shows no fault up to 50 km.
- **Thin edges** were counted, not judged in motion.

Keep a second view within a few kilometres of the main camera.

## Long views

The camera's `near` plane (`Camera`, `ludion docs components`; default 0.1 m) limits how precisely a
pixel's position is rebuilt from depth far away, which reflections, decals and fog rely on. The
distances above assume `near: 0.1`: with it, the error of that rebuild stayed under 0.001 rad (under
one pixel at 1080 rows) at every main-camera position measured, up to 50 km. Without the render origin it is 0.0046 rad at
1.4 km. A smaller `near` is less precise. Do not lower it for a long view.

## Probes

A scene whose first probe is more than 512 m from the world origin needs `ludion bake-probes` once
(`ludion docs reflection-probes`).

## Simulation far from the origin

Physics, queries and projectiles work in `f32` world coordinates. This page covers drawing only and
says nothing about them.

## Next

- `ludion docs camera` — the camera the origin follows
- `ludion docs render-views` — secondary views
- `ludion docs reflection-probes` — baking probes
