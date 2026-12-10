# Plan: Procedural cloud sky

> Status: **01 shipped** (an external game's request 0041): `Environment.clouds`, one stateless cloud density with its
> CPU twin, and the layer drawn by the sky pass, lit toward the sun.

## Why

An external game asks for a moving cloudy sky (request 0041). The engine's sky is a procedural gradient by decision, never
an image asset, so clouds are procedural too: one layer, cheap enough to evaluate per pixel and readable by every term
that has to agree with it.

## Decisions

1. **A field on `Environment`, not a component.** `Environment.clouds: Option<Clouds>`. The sky pass exists only under an
   `Environment`, so a sibling component without one would draw nothing and need its own orphan and duplicate
   diagnostics; the field takes `Environment`'s lowest-`EntityId` rule, and clouds are lighting, which it owns. An absent
   field is not serialized, so existing scenes keep their canonical bytes and `WorldHash`.
2. **One function, two lanes.** `shaders/snippets/clouds.wgsl` holds `cloud_density(xz, shape, look)` and
   `cloud_plane_xz(origin, dir, altitude)`; `ludion-renderer`'s `clouds.rs` holds the CPU twin.
   `shape = (offset.x, offset.y, 1/scale, cover)`, `look = (softness, altitude, 1 = on, 0)`, packed once by
   `CloudData::lanes`. Every consumer takes those two lanes and calls that function (the sky with the view ray from the
   camera, a ground term with the ray from the surface toward the sun), so they agree by construction. The layer is on
   `RenderScene`, not `EnvironmentData`, which keys the IBL bake: a moving offset never reaches that key.
3. **Periodic lattice, wrapped offset.** The value noise repeats every 256 cells on the base octave; every octave is an
   integer multiple (lacunarity 2, whole-cell shifts, no rotation), so the field repeats every `256 · scale` metres. The
   CPU computes `offset = rem_euclid(drift · t + seed_cells · scale, 256 · scale)` in `f64`, so a wrap moves nothing and
   the shader never sees raw time or a large number. The hash is integer PCG; 5 octaves, one domain warp.
4. **Coverage remap, exact at the ends.** `w = max(softness, 0.02) / 2`, `c = mix(1 + w, -w, cover)`,
   `d = smoothstep(c - w, c + w, n)`: cover 0 is clear everywhere, cover 1 is overcast.
5. **Drawing only.** Time is extract's game-clock `now` (a held clock holds the clouds; present interpolation does not
   blend it). Nothing is hashed into `WorldHash` and the sim reads nothing.
6. **The sky draw.** Over the gradient and the disc, faded out below `dir.y = 0.12` so grazing hits do not alias and the
   horizon seam with the haze stays the bare gradient. Lit colour is `color` plus the sun scattered through a
   Henyey-Greenstein lobe (scaled so isotropic is 1), reduced by a second density tap toward the sun. A camera above the
   layer sees none; probe captures drop it; secondary views keep it.
7. **Deferred: a sim-side sun-share query.** The CPU twin lives in `ludion-renderer`; a query the sim reads would move it
   to a GPU-free crate.

## Waves

- **01** — the component, the density and its twin, the sky draw.
- **02** — sun attenuation on surfaces, light shafts, ambient/IBL following cover.
- **03** — docs topic and component row, gallery scene, golden, `--frames` strip, budget.

## Status

- **01 shipped.** GPU tests pin that cover 0 renders byte-identically to no layer and that the drawn clouds agree with
  the CPU twin.
