# Plan: Large scenes — drawing and simulating far from the world origin

> Status: **drawing around a render origin and the simulation extent to 50 km are mechanized** (see Status). What a game author reads is
> `ludion docs large-worlds`; the engine side is `ludion devdocs engine-image-paths`.

## The request

A scene tens of kilometres across should look as it does at the world origin, with nothing for the
game to switch on. The fault is in drawing: GPU positions are `f32`, so far from the origin vertices
snap, shadows stripe and everything rebuilt from the depth buffer drifts.

## Decisions

- **A render origin, chosen by the engine.** Per axis: zero while the camera is within 512 m of the
  world origin, else a multiple of 1024 m, kept until the camera is 768 m from it. It is presentation
  state: never hashed, recorded or sent.
- **Subtracted on the CPU, where a world value enters a picture:** at the root of each hierarchy fold,
  and at each absolute value read outside one. A child composes on an already small parent.
- **World-anchored patterns** (rain, clouds, terrain, shadow texels) add the origin back as a whole
  lattice offset, so a move shifts nothing.
- **Bakes stay in world space.** Probes and GI volumes are captured and voxelised once; an origin
  move recaptures, revoxelises and rebakes nothing.
- **Zero within 512 m** keeps every existing picture byte for byte: at origin zero each subtraction
  changes no bit.
- **One origin for every view of a frame**, the main camera's.

Rejected:

- **`f64` coordinates** in the simulation or the wire: every hash moves and every system slows.
- **Rebasing the simulation** (moving bodies back toward zero): changes simulation results and replays.
- **A pass over the finished scene** that subtracts afterwards: the precision is already lost when a
  child has been composed with a large parent.
- **An offset per batch** in the shaders: every shader that relates two positions would have to agree
  on whose offset it holds.

## Measured

RTX 3090 with a Ryzen 9 5950X, release, 1080p unless said.

| what | result |
| --- | --- |
| far against near, 10 gallery scenes, 3 offsets (to 51 km in x/z, 10 km up) | SSIM 0.999994 or better, largest difference 1/255 |
| the same without an origin (decals at 51 km) | SSIM 0.938, largest difference 185/255 |
| headless render, views and sheets at 51 km | every pixel identical |
| flight at 300 m/s across a move, x, y, x+y | no step: the move frame changes at most 1.1 times what others do |
| gallery goldens against the build before the arc | 146 of 146 identical |
| move frame, extra: 1k / 10k / 50k root statics | 0.08 / 1.5 / 19.5 ms |
| move frame, extra: 1k / 10k / 50k, half under rotated parents | 0.29 / 3.9 / 24.7 ms |
| move frame with probes or a GI volume | no bake, no voxelisation, no extra cost |
| move past an IK-held item inside a 24 m GI volume, 0.25 m cells | +3.4 ms (revoxelised) |
| near the origin, extract of 10k static roots, before the arc and after | 0.062 → 0.074 ms |
| choosing the origin, per extract | 0.0003 ms (lights) to 0.079 ms (50k entities); camera found among its carriers, 0.0001 ms at 50k, or 0.036 ms for a presentation camera spawned after 50k presentation entities (unpinned M5) |

The 10k half-parented move has a bar of 3.71 ms. Five runs gave a median of 3.91 ms (3.39–4.18),
three later runs 3.42 ms (3.29–3.87): it sits at the bar, not clearly under it.

The extra 0.012 ms near the origin was the stream camera being resolved once more per extract. Stale since
2026-12-31: the camera is now found among its carriers (last row of the table).

## What waits

- **Depth.** Reflections and long views rebuild positions from a forward depth buffer, whose
  precision is set by the `near` plane (assumed 0.1 m). A reversed-depth change owns this.
- **Extent.** Measured to 51 km in x/z and 10 km up. Larger worlds were not looked at.
- **A 2048 m cell**, which would halve the number of moves at twice the position error.
- **An origin per view.** A second view far from the main camera shows ragged decals from 10 km and
  striped local shadows from 15 km (`ludion docs large-worlds` holds the table). Trigger: a game
  that needs two views kilometres apart.
- **Slow motion the `f32` simulation cannot hold** at 50 km, measured and documented, not fixed:
  rigid bodies are reliable from about 4.7 m/s, stop below about 0.47 m/s and can run up to twice as
  fast between 0.5 and 1 m/s and about 6 % slow at 1 to 2 m/s (inside the physics engine; resting bodies
  sleep as at the origin); slow projectiles and plain
  `translation += v * dt` stop at 0.1 m/s; a tall stack 50 km up stands but does not settle, its top
  creeping about 5 cm in 10 s. Numbers in `ludion docs large-worlds`.

## Status

- **Mechanized:** the origin end to end — statics kept across moves, bakes in world space,
  interpolation and the late camera latch correct across a move, headless renderers included; the
  far-against-near, flight and move-cost tests (`cargo nextest run -p ludion-engine -E
  'test(large_world)'`; the move benches are ignored tests in `origin_move_bench`).
- **IK-held items:** GI and the probes solve socket IK around the world origin, so a move
  voxelises nothing.
- **Simulation extent to 50 km:** `CharacterMotor` carries the move its `f32` feet could not hold
  (`CharacterMotorState.remainder`, beyond 512 m on an axis only, so nearer worlds hash as before);
  `camera_ray`, `world_to_pixel`, `world_anchor` and `box_select` build their matrix around the
  camera's 1024 m cell (`ludion_engine::cell_origin`), bit-identical within 512 m. Tests at ±50 km on
  every axis: `motor_far`, `far_extent` (physics), `spatial3d_far`, the projectiles' `far`, and
  `large_extent` in the engine (`cargo nextest run -p <crate> --test <name>`; the engine's run as
  `-p ludion-engine -E 'test(large_extent)'`). `examples/gallery/staged/far-extent.yaml` is a scene of
  moving bodies 50 km out, tested by `far_extent_scene`, with a provisional budget,
  `budgets/pinned-rtx3090-far-extent.toml`. Numbers and limits: `docs/large-worlds.md`.
- **Not measured:** the second pinned platform; thin edges in motion through a second view.
