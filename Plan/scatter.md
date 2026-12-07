# Plan: Scatter — grass, trees and rocks placed on the terrain, plus shared wind and render time

> Status: **planned (2026-12-06); nothing built.** Design settled with the owner on 2026-12-06.
> Driven by an external game's request 0013. Needs `Plan/terrain.md` (T1, T2, T4); the shared wind
> and render time (W1) need nothing from it.

## Problem

A field of grass and a forest cannot be authored as entities: tens of millions of blades would cost
extract, hashing and draw per instance. The request needs grass, two tree kinds and rocks that stay
cheap as the map grows, with trees that block movement.

## Decisions

1. **General any-mesh scatter, expressed as layers of the terrain document**, not usable without a
   terrain. The ground already knows its layers, slope, height and paths; a scatter field with its
   own ground model would duplicate all of them.
2. **Rules read the ground:** layers, slope, height, named paths, a noise and an optional density
   image. A path keeps its corridor clear, so roads stay open without hand placement.
3. **Placement is a pure function of seed and ground, per ground patch.** No stored instance list,
   so a patch can be regenerated on demand, a recipe edit changes it minimally, and the same seed
   gives the same result.
4. **Collider kinds are placed for the whole map at load** and become normal static colliders
   (capsule or box), visible to nav, the motor and rays. They are simulation state, so their
   placement is bit-identical across architectures and covered by a hash test. **Other kinds are
   placed only near the camera**, so cost does not grow with the map's blade count.
5. **Drawn only otherwise: no world-hash term** apart from the colliders.
6. **Per-kind draw range.** Grass shrinks into the ground at its range; trees fade with a dither.
   Quality levels scale density and range.
7. **Sway from height above the base**, in the vertex shader, from the shared wind and render time;
   the same code in the shadow and prepass variants so shadows sway with the blade.
8. **Per-kind shadow switch:** trees cast, grass-like kinds do not by default.
9. **No ECS entity per instance.** Instances are compact per-patch data (position, yaw, scale,
   kind), generated on a worker into a bounded cache.
10. **Shared wind (W1):** one `Wind` resource (direction, strength, gusts) as a scene field. Rain's
    own wind field is removed and every scene that sets it is migrated in the same wave, so there
    is one way to set wind (CLAUDE.md: remove the first way before adding a second).
11. **One render time for shader motion** taken from the game clock at extract, wrapping safely: it
    holds when the game clock holds, so a tick always draws the same picture (determinism of images).
    Rain moves onto it if that is clean.
12. **Design target** about 1.5 ms on the M4 at 1080p; pinned from measurement, provisional until the
    owner confirms. Must run correctly on iOS; no iOS budget.

## Waves

- **W1 — shared wind and render time.** `Wind` resource and scene field; rain reads it and loses its
  own `wind`; migrate the engine gallery and the private reference game's scenes and note the change
  for external games in request close-outs; check which rain goldens move. One render-time value in
  the frame uniform. Tests: a held clock draws identical frames; the same tick draws the same image
  twice. Docs: `ludion docs wind`; update `weather`.
- **S1 — placement and colliders.** In `ludion-terrain`: `scatter` layers (kinds with mesh, weight,
  scale range, tilt to slope, optional collider, range, `cast_shadows`; density, seed, rules);
  placement as a pure function; whole-map static colliders; validation codes; `terrain stats` and
  `map` gain scatter counts and density. Tests: same seed, same placement; a path keeps its
  corridor clear; trees block a nav route and a ray.
- **S2 — draw scattered meshes.** A draw path: instances per ground patch, worker generation with a
  bounded cache, whole-map kinds uploaded once; culling per patch and per kind range; mesh detail by
  distance; the fade and sway; cutout and double-sided materials; base darkening for grass; shadows
  per the kind's switch.
- **S3 — close.** Quality scaling; a profile at two densities and two map sizes recorded here as
  proof that CPU cost does not grow with the blade count; `ludion docs scatter` with a runnable
  example; a gallery field with a fixed seed (grass, two tree kinds, rocks); Windows golden blessed
  and announced, macOS owed; pinned budget; full `check.mjs`; owner look owed; request 0013 close-out.

## Acceptance (request 0013)

- A field with grass, two tree kinds and rocks, from a fixed seed.
- Trees block a motor and a ray; grass does not.
- CPU cost does not grow with the blade count (the S3 profile).
- Grass and trees sway together under one wind; a held clock holds the sway.

## Left out

- **Grass bending under characters** — a game wants trampled grass; needs a per-frame character map.
- **Far tree cards** — forests seen from far away cost too much at full mesh detail.
- **Scatter without a terrain** — a game wants scattered meshes on its own floor meshes.

## Status

