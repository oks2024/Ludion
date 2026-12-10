# Plan: Procedural cloud sky

> Status: **01–03 shipped** (an external game's request 0041): `Environment.clouds`, one stateless cloud density with its
> CPU twin, the layer drawn by the sky pass, and the same density shading the sun on surfaces, gating the light shafts
> and turning the ambient overcast; `ludion docs clouds`, the `cloud-sky` gallery scene and a provisional budget.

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
   camera, a ground term with the ray from the surface toward the sun), so they agree by construction (the sky's
   band-limit, decision 6, only removes detail below a pixel). The layer is on
   `RenderScene`, not `EnvironmentData`, which keys the IBL bake: a moving offset never reaches that key.
3. **Periodic lattice, wrapped offset.** The value noise repeats every 256 cells on the base octave; every octave is an
   integer multiple (lacunarity 2, whole-cell shifts, no rotation), so the field repeats every `256 · scale` metres. The
   CPU computes `offset = rem_euclid(drift · t + seed_cells · scale, 256 · scale)` in `f64`, so a wrap moves nothing and
   the shader never sees raw time or a large number. The hash is integer PCG; 5 octaves, one domain warp.
4. **Coverage remap, exact at the ends.** `w = max(softness, 0.02) / 2`, `c = mix(1 + w, -w, cover)`,
   `d = smoothstep(c - w, c + w, n)`: cover 0 is clear everywhere, cover 1 is overcast.
5. **Drawing only.** Time is extract's game-clock `now` (a held clock holds the clouds; present interpolation does not
   blend it). Nothing is hashed into `WorldHash` and the sim reads nothing.
6. **The sky draw.** Over the gradient and the disc, faded out from `dir.y = 0.15` down to `0.03` so the horizon seam
   with the haze stays the bare gradient. Grazing hits would alias and shimmer as the clouds drift, so the sky draws
   `cloud_density_lod`: each octave fades to its mean as the pixel's footprint on the layer (`fwidth`) grows from half
   its cell to all of it, and a footprint of 0 is `cloud_density` bit for bit. Only the sky takes it; the ground, shafts
   and ambient keep the full field. The domain warp and a hard `softness` still leave a few faint pixel-high lines low
   in the sky, which the fade carries. Lit colour is `color` plus the sun scattered through a
   Henyey-Greenstein lobe (scaled so isotropic is 1), reduced by a second density tap toward the sun. A camera above the
   layer sees none; probe captures drop it; secondary views keep it.
7. **Deferred: a sim-side sun-share query.** The CPU twin lives in `ludion-renderer`; a query the sim reads would move it
   to a GPU-free crate.
8. **The sun term, at the unlifted point.** `cloud_sun_share(p, to_sun, shape, look)` (and its CPU twin) is
   `1 - cloud_density` where the ray toward the sun meets the layer, exactly 1 above the layer or with the sun at or
   below the horizon. Meshes, lit decals, terrain and the wrap term multiply the sun by it, behind a uniform gate, at the
   surface point (the camera eye for a viewmodel), never at the point the terrain's rise lifts: that lift belongs to the
   shadow-map lookup alone. A sun with no shadow map is shaded too; clouds take the colour, not the map.
9. **Shaft knots.** The march takes 5 cloud shares per ray (`CLOUD_SHAFT_KNOTS`, tunable) and interpolates per step. The
   sun's rays are parallel, so the share varies slowly along the eye ray; a density evaluation per step would cost about
   16M evaluations a frame at 32 steps and half resolution.
10. **Overcast ambient.** Diffuse irradiance and the sky's specular IBL blend toward the cloud colour by `cover`: even
    and direction-free, in the shading, so the IBL cache key stays static. Probe captures carry no layer.
11. **Cost.** One density is 15 value noises. On the pinned Windows GPU at 1080p, `cloud-sky.yaml` against itself
    without the layer: ground +0.12 ms (estimated 0.1–0.2), sky +0.20 ms, shafts +0.23 ms (estimated 0.15), GPU frame
    +0.54 ms (`budgets/pinned-rtx3090-cloud-sky.toml`); the M4 likely 3–4 times that. It is per
    pixel, so crowd size does not scale it beyond overdraw. If the budget breaches, the levers in order: fewer warp
    octaves in the one function (every consumer follows), then a per-frame cloud-share texture baked from it (a new
    graph pass).
12. **Deferred: consumers that keep the clear-sky sun.** Lit billboards (sprites, particles, rain) ignore cloud shadow;
    the trigger is "a game sees sunlit particles inside a cloud shadow". The GI bake and injection sun, the composite's
    haze colour and point/spot scatter do not read the layer either.
13. **No committed drift strip.** The golden pins the look and `needs_gpu_cloud_sky_drifts_without_flicker`
    (`ludion-testkit`'s `tests/gallery.rs`) pins the motion; the strip itself is generated on demand with
    `ludion render --frames`, as `ludion docs clouds` shows.

## Waves

- **01** — the component, the density and its twin, the sky draw.
- **02** — sun attenuation on surfaces, light shafts, ambient/IBL following cover.
- **03** — docs topic and component row, gallery scene, golden, `--frames` strip, budget.

## Status

- **01 shipped.** GPU tests pin that cover 0 renders byte-identically to no layer and that the drawn clouds agree with
  the CPU twin.
- **02 shipped.** GPU tests pin that cover 0 stays byte-identical to no layer, that the ground's cloud shadow agrees with
  the CPU twin, that full cover takes the sun off wrapped meshes and terrain and leaves the shafts nothing, and that
  overcast ambient is even. The macOS goldens' byte identity is owed to the M4.
- **03 shipped.** The `clouds` docs topic, `examples/gallery/cloud-sky.yaml` with its Windows golden, the drift test, the
  sky's band-limit (decision 6) with a GPU test that the horizon does not shimmer, and a provisional RTX 3090 budget
  (the layer is 0.54 ms of GPU frame, decision 11). The macOS golden and budget twin are owed.
