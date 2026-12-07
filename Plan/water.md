# Plan: Water — a drawn river and flat water surface

> Status: **planned (2026-12-06); nothing built.** Design settled with the owner on 2026-12-06.
> Driven by an external game's request 0014. The simulation side (the depth query and the nav
> per-class deepest-water rule) ships with terrain: see `Plan/terrain.md` decision 10. Needs T1 for
> river sources and W1 of `Plan/scatter.md` for shared wind and render time.

## Problem

Rivers and ponds need a surface that moves, tints with depth, meets the shore and refracts what lies
under it. The renderer has none: `transparents` reads neither scene colour nor depth, and the SSR
pyramid exists only when SSR is on.

## What exists (2026-12-06)

- `scene` writes HDR, normal and roughness, F0 and a sampleable `scene_depth`.
- `blend_depth: nearest` is a precedent for a mid-pass depth copy.
- Reflections come from the procedural sky and probes; screen reflections are `Plan/reflections.md`'s
  opt-in SSR.
- Rain has a map the surface can read for ripples.

## Decisions

1. **One `Water` component with two sources:** a river along a terrain path (the ribbon drops with
   the path), or a flat area at one level, which needs no terrain. The path source reuses the river
   the ground was cut for, so bed and surface agree.
2. **Geometry is generated, not authored:** a ribbon along the path or a flat sheet.
3. **No ocean waves.** Small wind-driven waves only; open sea is a different cost class.
4. **A `water` pass after the opaque scene and decals**, with copies of scene colour and scene depth
   as inputs (the `blend_depth: nearest` precedent); it writes into `transparent_depth` so fog,
   depth of field and shafts see the surface. Draw order against sprites, particles and blended
   meshes is decided in A1 and documented.
5. **Shading:** flow from the path, slower at banks, moving procedural normals by the shared render
   time; depth tint and shore edge from the scene depth; refraction from the scene colour copy with
   a depth guard so things in front do not bleed; sun specular and received shadows; rain ripples
   from the existing rain map.
6. **Reflects sky and probes always**, and the screen by the water's own switch, on by default. When
   the water asks, the SSR depth and colour pyramids are built or reused even if `PostProcess.ssr` is
   off, so the water does not depend on a global post toggle.
7. **Quality LOW and iOS get a cheaper form:** sky and probes only, and a cheaper refraction or none.
   It must run correctly on iOS; no iOS budget.
8. **Design target** about 0.7 ms on the M4 at 1080p; pinned from measurement, provisional until the
   owner confirms.

## Waves

- **A1 — pass and geometry.** The `Water` component and its two sources; the ribbon and the sheet;
  the `water` pass with colour and depth copies and writes to `transparent_depth`; draw order;
  the frame graph dumps show the pass.
- **A2 — shading.** Flow, waves, depth tint, shore, refraction, lighting, screen reflections by the
  water's switch, rain ripples, the LOW and iOS form. Test: the same tick renders the same image twice.
- **A3 — close.** `ludion docs water` with a runnable example, with the depth query and nav rule
  cross-linked from `nav` and `terrain`; a gallery river with a bridge and a flat pond without
  terrain; Windows goldens blessed and announced, macOS owed; pinned budget; full `check.mjs`; owner
  look owed; request 0014 close-out.

## Acceptance (request 0014)

- A river that follows its path and drops with it, with flow, depth tint, a shore edge and refraction.
- A flat pond with no terrain in the scene.
- Rain ripples on the surface; fog, depth of field and shafts see it.
- The same tick renders the same image twice.

## Left out

- **Foam and wakes from characters** — a game wants wading to disturb the surface; needs a per-frame
  character map.
- **Ocean waves** — a game needs open sea with large swell.

## Status

