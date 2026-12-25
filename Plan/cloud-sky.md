# Plan: Procedural cloud sky

> The dev-only cloud volume and its `LUDION_SPIKE_CLOUDS*` switches are removed.

> Status: **01–03, 05, 06, 07a and 07b shipped** (an external game's request 0041): `Environment.clouds`, one stateless cloud
> density with its CPU twin, the layer drawn by the sky pass, and the same density shading the sun on surfaces, gating
> the light shafts and turning the ambient overcast; `ludion docs clouds`, the `cloud-sky` gallery scene and a
> provisional budget; `Clouds.offset` and `Clouds.shadow`, and an overcast horizon; the cloud shadow on lit billboards;
> the `cloud_weather` example.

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
   `cloud_plane_xz(origin, dir, altitude)`; `ludion-renderer`'s `clouds.rs` holds the CPU twin. `shape = (offset.x,
   offset.y, 1/scale, cover)`, `look = (softness, altitude, 1 = on, shadow)`, packed once by `CloudData::lanes`. Every
   consumer takes those two lanes and calls that function (the sky with the view ray from the camera, a ground term with
   the ray from the surface toward the sun), so they agree by construction (the sky's band-limit, decision 6, only
   removes detail below a pixel). The layer is on `RenderScene`, not `EnvironmentData`, which keys the IBL bake: a
   moving offset never reaches that key.
3. **Periodic lattice, wrapped offset.** The value noise repeats every 256 cells on the base octave; every octave is an
   integer multiple (lacunarity 2, whole-cell shifts, no rotation), so the field repeats every `256 · scale` metres. The
   CPU computes `offset = rem_euclid(drift · t + offset + seed_cells · scale, 256 · scale)` in `f64`, so a wrap moves
   nothing and the shader never sees raw time or a large number. The hash is integer PCG; 5 octaves, one domain warp.
4. **Coverage remap, exact at the ends.** `w = max(softness, 0.02) / 2`, `c = mix(1 + w, -w, cover)`,
   `d = smoothstep(c - w, c + w, n)`: cover 0 is clear everywhere, cover 1 is overcast.
5. **Drawing only.** Time is extract's game-clock `now` (a held clock holds the clouds; present interpolation does not
   blend it). Nothing is hashed into `WorldHash` and the sim reads nothing.
6. **The sky draw.** Over the gradient and the disc, the masses faded out from `dir.y = 0.15` down to `0.03`. Under that
   fade the gradient blends toward `color` by `cover` (not `shadow`: it is what the sky looks like), so an overcast sky
   has no clear strip at the horizon. In a gradient scene the weight is full down to the horizon, so at high cover the line steps to
   `sky_ground` below it and to the haze's gradient colour on fogged ground. Geometry normally hides the ground side;
   trigger to revisit: the haze reading the layer in a gradient scene (decision 12; the atmosphere's does, decision 21),
   since fogged ground seen from ground level is the visible case. Grazing hits would alias and shimmer as the clouds drift, so the sky draws `cloud_density_lod`: each
   octave fades to its mean as the pixel's footprint on the layer (`fwidth`) grows from half its cell to all of it, and
   a footprint of 0 is `cloud_density` bit for bit. The sky and the shafts (decision 9) take it; the ground keeps the
   full field (decision 14). The domain warp and a hard `softness` still leave a few faint pixel-high lines low in the
   sky, which the fade carries. Lit colour is `color` plus the sun scattered through a Henyey-Greenstein lobe (scaled so
   isotropic is 1), reduced by a second density tap toward the sun. A camera above the layer sees none; probe captures
   drop it; secondary views keep it.
7. **Deferred: a sim-side sun-share query.** The CPU twin lives in `ludion-renderer`; a query the sim reads would move it
   to a GPU-free crate.
8. **The sun term, at the unlifted point.** `cloud_sun_share(p, to_sun, shape, look)` (and its CPU twin) is `1 - shadow
   · cloud_density` where the ray toward the sun meets the layer, exactly 1 above the layer or with the sun at or below
   the horizon. Meshes, lit decals, terrain and the wrap term multiply the sun by it, behind a uniform gate, at the
   surface point (the camera eye for a viewmodel), never at the point the terrain's rise lifts: that lift belongs to the
   shadow-map lookup alone. A sun with no shadow map is shaded too; clouds take the colour, not the map. The wrap term
   reuses the share `shade` computed (`Shaded.sun_cloud`) and evaluates its own only where `shade` had none.
9. **Shaft shares, spaced on the layer.** Moving `t` metres along an eye ray moves the point looked up on the layer by
   `t · |ray.xz − to_sun.xz · ray.y / to_sun.y|`, about `t` for a level ray, so a long march crosses many cloud masses and
   a fixed few shares spread over it cannot show the gaps (five of them over 3750 m sat 937 m apart under 220 m clouds).
   The march takes a share every quarter of a base-octave cell of layer (`SHAFT_CLOUD_CELLS`), never closer than its own
   steps, as it reaches them, interpolating between the two around each step: at most `steps + 1` shares a ray.
   `cloud_sun_share_lod` band-limits each to that spacing, and a dropped octave costs nothing. The beams are blurred at
   half resolution, where finer detail does not show. **Past the layer's plane** an upward ray from below keeps the share
   where it left through the layer (`t` clamped to `0.999` of the plane's distance): the share is 1 once the point is
   above the plane, and the jump there was smeared along the whole ray by the interpolation, as a dark eye at the sun
   and rings that moved with the spacing. The cloud drawn there hides the lit air behind it, so nothing is lost. One
   rule in shared code serves both modes (08a).
10. **Overcast ambient.** Diffuse irradiance and the sky's specular IBL blend toward the cloud colour by `cover ·
    shadow`: even and direction-free, in the shading, so the IBL cache key stays static. Probe captures carry no layer,
    so the sky fraction a `ReflectionProbe` relights takes the same blend (`overcast_sky`) and no seam shows at its
    edge. Every blend sits behind a positive weight, which keeps its arithmetic out of a frame without clouds.
11. **Cost.** One full density is 15 value noises. On the pinned Windows GPU at 1080p, `cloud-sky.yaml` against itself
    without the layer: ground +0.12 ms, sky and billboards +0.23 ms (the lit tilemap walls, about 15 % of the frame,
    about 0.04 of it), shafts +0.58 ms, GPU frame +0.93 ms (`budgets/pinned-rtx3090-cloud-sky.toml`); the M4 likely 3–4
    times that. It is per pixel, so crowd size does not scale it beyond overdraw. The shafts' share is what decision 9's
    spacing costs, and the cheaper settings measured give back the gaps (`needs_gpu_shafts_resolve_the_cloud_gaps`, error
    0.046 as built, bound 0.09): half a cell between shares reads 0.141 (shafts +0.42 ms), one octave a share 0.130
    (+0.38 ms), and at least two march steps between shares keeps 0.056 but saves little (+0.56 ms). The next lever is a
    per-frame cloud-share texture baked from the one function, which the march reads with one fetch a step (a new graph
    pass); trigger: the M4 twin's measurement, or a game's frame budget breaching. For the other passes: fewer warp
    octaves in the one function (every consumer follows).
12. **Deferred: consumers that keep the clear-sky sun.** The GI bake and injection sun, the composite's haze colour and
    point/spot scatter do not read the layer.
13. **No committed drift strip.** The golden pins the look and `needs_gpu_cloud_sky_drifts_without_flicker`
    (`ludion-testkit`'s `tests/gallery.rs`) pins the motion; the strip itself is generated on demand with
    `ludion render --frames`, as `ludion docs clouds` shows.
14. **No band-limit on the ground.** A low sun on a slope stretches the lookup several metres per metre of ground, so far
    ground could alias. On a 30° slope 3 km out under a 10° sun, one tick apart, the CPU twin gives 0.299 mean byte
    difference at pixel centres, 0.242 supersampled and 0.207 band-limited: most of the change is the clouds moving, and a
    footprint gets under the supersampled frame by over-blurring. It would also need `fwidth` hoisted out of the
    non-uniform sun branch of every lit shader. `needs_gpu_ground_cloud_shadow_does_not_shimmer` bounds the GPU frame at
    0.28 (it reads 0.227). Trigger to revisit: a game shows visible ground shimmer.
15. **Soft edges.** The ground's partial shadow is pinned against the CPU twin. The sky's lit colour (the second tap and
    the Henyey-Greenstein lobe) has no twin: its density twin is pinned where it reads 0 or 1, and shares the remap the
    ground check pins.
16. **`offset` and `shadow`.** `offset` is metres added to the drift before the wrap. Varying wind needs it: changing
    `drift` at runtime teleports the field by `Δdrift · t`, so a game sets `drift: [0, 0]` and integrates `offset`, and
    the renderer stays stateless. `shadow` scales the share and the overcast weight, both on existing lanes: `0` lights
    the scene as with no layer while the sky still draws it.
17. **Lit billboards.** Sprites, tilemaps, particles and rain take `cloud_sun_share` on the sun term, from the light
    header's copy of the two lanes. A lit sprite takes it once, at the midpoint of its bottom edge, so a standing sprite
    is uniform and matches the ground under it; a tilemap cell is a surface and takes it per pixel; a particle, streak or
    splash takes it at the point its light is already evaluated at. Unlit billboards and world text take none.
18. **A public period.** `Clouds::PERIOD_CELLS` and `Clouds::period_metres()`: a game that integrates `offset` needs the
    period to wrap it. `ludion-engine`, which sees both crates, pins it to the WGSL `CLOUD_PERIOD` at compile time.
19. **A marched mode.** `Clouds.mode: flat | slab` (`CloudMode`, default `flat`, not serialized at the default) chooses
    only how the sky draws the layer; the ground shadows, shafts and ambient read the same density field in both. `slab`
    is the sky draw's own march of a slab one cloud scale thick standing on `altitude` (`Plan/volumetric-clouds-and-sky.md`):
    a pipeline choice on the CPU, with the baked coverage and detail textures built the first frame a scene asks, so a flat
    scene bakes nothing and keeps its bytes. A ray's cover is cut by up to 20 % toward the horizon on broken cover only
    (smoothstep 0.25 to 0.5 in, 0.6 to 0.85 out, the cut fading with elevation up to 0.6), because a ray at a low angle
    runs many scales sideways through a slab and would close every gap; cover from 0.75 up stays closed. Thinning the slab
    instead turned low clouds into streaks. An orthographic camera sees one direction, so the march does not jitter.
    **Ambient, an owner decision of 2026-12-11** that amends "lighting derived from sun and sky": a slab's shaded side
    is lit by the sky's own colours for broken cloud and eases into `color` as the authored cover closes (smoothstep 0.5
    to 0.9; `color` scaled 0.75 at the base to 1.6 at the top, so a sunless overcast seen from below lands within 10 % of
    the flat layer's, 2 % measured). So `color` is the radiance of an overcast's shaded side in both modes, and in `slab`
    it does not change broken clouds: darken the sky colours too. Under the atmosphere the overcast eases into `color`
    the same way, the frame's colour having followed the sun (decision 21).

20. **A quality tier for the slab.** `Quality::cloud_slab` (off only at `low`: the sky draws the layer flat, byte for byte
    as the scene authored `mode: flat`, with no bake) and `QualityParams::{cloud_scale, cloud_steps, cloud_light_steps}`.
    An exported iOS app also draws the flat layer unless `[ios] cloud_slab = true`, under any saved or requested preset;
    `LUDION_QUALITY` overrides that default. The slab has one draw: the march runs in its own `cloud_march` pass over a
    half-float transient at `cloud_scale` of the render extent, at any scale up to `1.0` (`PostChain::cloud_march` from
    `for_scene`, `masked` and `frame_chain`, like `paint_scale`), reading the opaque depth only to skip the texels whose
    whole composite footprint is covered by geometry, and the sky draw (`sky_cloud_layer.wgsl`) composites it at full
    resolution inside its own depth test, so silhouettes stay sharp and no cloud bleeds onto geometry. The march outputs
    in-scattered light (rgb) and transmittance (a); the background, the horizon band and the sun disc stay a function of
    the view direction that the composite multiplies, so stars and bodies can later sit between them. The filter is a
    four-tap tent at half a march texel and the jitter stays on. Values: `full` = `high` 0.5 / 64 / 6, `medium` 0.5 / 40 /
    6. `full` and `high` draw the slab the same: nothing with more steps (96, 128) or more pixels (0.75, 1.0) was visibly
    closer to the reference, and the best (0.75 / 96) gained at most 0.0012 SSIM (0.0006 on `away-0.54`, 0.0012 on
    `low-sun`) for 1.3 to 2.5 times the time (2.18 ms against 0.87 on `away-0.54`; 0.5 / 96 costs 1.11). The coverage mip
    is read at the footprint `SLAB_FOOTPRINT_STEPS` = 128 steps would give: read at the march's own step, 40 or 64 steps
    picked a mip so blurred along a long low ray that small distant clouds fell below the threshold (covered share in
    `away-0.3`, a 256-step march at the render extent 0.1264, the supersampled reference 0.1358: 0.1202 at `high` and
    0.1177 at `medium` with the old cap of 56, 0.1276 and 0.1271 with 128; 256 measured the same, the cap costs 0.06 ms at
    most, and no 1080p setting reaches 0.1358). `medium` keeps faint vertical streaks on a low bank and a little grain on
    small clouds' edges (40 steps with the jitter); no crawl in a 0.05° per frame pan.
    **The reference** is the same march at 3840x2160 and 512 steps, box-filtered to 1080p: a plain 256-step march at the
    render extent is itself aliased at cloud edges (it lacks about 7 % of the covered pixels in `away-0.3`), so a variant
    measured against it is rewarded for sharing its aliasing. Against the supersampled one, SSIM on the sky-only twins of
    `away-0.54`: `high` 0.9971, `medium` 0.9963, 0.75 / 96 0.9977 (all at the cap of 128 or 256); `high` at the old cap of
    56 0.9956. The tier keeps no temporal state; `LUDION_SPIKE_CLOUDS=volume` (since removed) ignores it. A quality change in play
    rewrites the step counts in the slab's parameter buffer and never re-bakes. Measured on the pinned RTX 3090 at 1080p
    (`cloud_march` plus `transparents`, `cloud-slab` | `away-0.54`, median of four runs): `full` and `high` 0.56 | 0.87
    ms, `medium` 0.40 | 0.61, against 1.11 | 2.48 for the in-draw march the tier replaced. The M4 figure is an estimate,
    not a measurement.
    **Golden:** `cloud-slab` was re-blessed for the new draw. Its one failing tile, a small blue gap in the low bank,
    reads the same at `cloud_scale` 1.0 (mean difference 0.65 against 2.2 to the old golden), so the fainter gap is the
    footprint cap bringing back cloud the old draw missed, not the half resolution.

21. **Under the atmosphere the clouds, the haze and the far field follow the sun.** Decided on the CPU once a frame
    (`Renderer::frame_sky`); gradient scenes keep every byte.
    - **Colour.** A cloud scatters light from every side, so `live = color * level(y) / level(1) + floor * night(y)`
      with `level(y) = sunlight(y) + 2 * (horizon / 3 + 2 * zenith / 3)` of the air's gradient and `floor` the authored
      gradient at height 0.45. The light on level ground was tried first: overcast went black at 6 degrees.
    - **Horizon.** The band `mix(sky, color, cover)` and the masses each stand over the clear sky and `fade` passes from
      one to the other: blending one over the other leaked up to a quarter of the sky, stars and disc included. The
      planet's ground under the horizon is lit by the cloud, or its sunlit ground drew a line under an overcast.
    - **Haze.** The sky's share of the haze takes the band's mix, folded into `fog_color` and `fog_sky`.
    - **Shade of a setting sun.** The share lifts the sun's height to 1e-3 (`cloud_look.z` = 2): the sun still lights
      from just under the horizon, and unshaded it popped through a closed layer.
    - **Stars and nebula** fade by their contrast with the zenith; sky bodies do not.
    - **Left.** Far slab rays are not opaque at cover 1 (up to 4 levels of stars at 2 degrees); grazing suns stripe walls
      under broken cloud; the fallback's slab loses its sun within a quarter degree.

## Waves

- **01** — the component, the density and its twin, the sky draw.
- **02** — sun attenuation on surfaces, light shafts, ambient/IBL following cover.
- **03** — docs topic and component row, gallery scene, golden, `--frames` strip, budget.
- **06** — `Clouds.offset`, `Clouds.shadow`, the overcast horizon band.
- **07a** — the cloud shadow on lit billboards.
- **07b** — the public period, the weather example, the docs for changing weather, billboards in the budget scene.
- **08a** — `Clouds.mode: slab` shipped from the slab spike, the shaft plane rule (decision 9), a `cloud-slab` gallery scene.

## Status

- **01 shipped.** GPU tests pin that cover 0 renders byte-identically to no layer and that the drawn clouds agree with
  the CPU twin.
- **02 shipped.** GPU tests pin that cover 0 stays byte-identical to no layer, that the ground's cloud shadow agrees with
  the CPU twin, that full cover takes the sun off wrapped meshes and terrain and leaves the shafts nothing, and that
  overcast ambient is even. The macOS goldens' byte identity is owed to the M4.
- **03 shipped.** The `clouds` docs topic, `examples/gallery/cloud-sky.yaml` with its Windows golden, the drift test, the
  sky's band-limit (decision 6) with a GPU test that the horizon does not shimmer, and a provisional RTX 3090 budget
  (the layer's cost is decision 11). The macOS golden and budget twin are owed.
- **05 shipped.** Review fixes: the shafts resolve the cloud gaps (decision 9; the kept share's block error against a
  fine integral fell from 0.183 to 0.046), a reflection probe's sky fraction follows the overcast (decision 10), the wrap
  term shares `shade`'s lookup, and GPU tests pin the ground's shimmer and soft edges (decisions 14 and 15).
- **06 shipped.** `needs_gpu_zero_shadow_leaves_the_lighting_alone` and `needs_gpu_clouds_gate_the_shafts` (both
  projections) pin that `shadow: 0` lights as no layer, `needs_gpu_overcast_reaches_the_horizon` the horizon band.
- **07a shipped.** GPU tests (`render/tests/clouds_billboards.rs`) pin that a standing sprite matches the ground under
  it, that a tilemap takes the shadow per pixel, that lit particles and rain take it, and that a frame without clouds or
  with `shadow: 0` is byte-identical.
- **07b shipped.** The `cloud_weather` example with its twin-run hash test, `Clouds::period_metres()`, `ludion docs
  clouds` on changing weather, day and night and per-scene constants, and lit tilemap walls and sprites in
  `cloud-sky.yaml` (Windows golden re-blessed, budget re-measured). The macOS golden and budget twin are owed.
- **08a shipped (mechanized; the owner's look and the M4 goldens are owed).** `Clouds.mode` (`CloudMode`), the lazily
  baked slab pipeline, the cover cut and ambient blend (decision 19) and the shaft plane rule (decision 9) are in. The
  shaft rule moved the `cloud-sky` Windows golden (only the haze around the sun changes) and the component schema
  snapshot, and `examples/gallery/cloud-slab.yaml` has its own golden and drift test. The shaft march costs 0.85 ms on
  `cloud-sky` at 1080p, against 0.83 without the rule, inside its 1.7 ms ceiling. The slab adds about 0.9 ms of GPU
  over the flat layer there and bakes in about 6 to 7 ms once. GPU tests pin bake on demand, `cover: 0` identity, the
  camera just under the base, one colour under an orthographic camera, the clear share at a low angle (0.22 against
  0.04 without the cut), the overcast against the flat layer (within 2 %), the easing of `cover`, and the shaft gaps
  at the sun (0.040 against 0.080 without the rule). The macOS goldens and budget twins are owed.
- **08b1 shipped (mechanized; the M4 golden and budget twin and the owner's look are owed).** The slab tier of
  decision 20: the axes and toggle, the `cloud_march` pass and its composite for every slab scene, the covered-texel
  skip, tier changes in play, and GPU tests in `render/tests/cloud_slab.rs`. The in-draw march (`sky_slab.wgsl`) is
  gone; the `cloud-slab` Windows golden is re-blessed for the new draw and `cloud-sky` is unchanged.
- **08b2.** A budget file may name the preset it was calibrated at (`quality = "medium"`, absent = `full`);
  `profile --check` and `--profile-check` refuse a report at another with `L4020`. The RTX 3090 budgets are
  `budgets/pinned-rtx3090-cloud-slab.toml` (`full`) and `-cloud-slab-medium.toml`. The 150 ms first slab frame was
  the driver compiling the slab's compute pipelines inside it (`Plan/volumetric-clouds-and-sky.md`); the atmosphere's
  tables are now built only under the atmosphere sky, and `ludion docs clouds` says how to hide what is left.
- **Clouds, haze and stars follow the sun (decision 21; mechanized, the owner's look, the gallery-wide run and the
  macOS goldens and timings are owed).** GPU time of the sky on an RTX 3090 at 1080p (`needs_gpu_bench_atmosphere_layers`,
  median of three runs, sun at -8 | 30 degrees): atmosphere alone 0.24 | 0.24 ms, stars and nebula 0.98 | 0.24, eight
  bodies 0.33 | 0.33, flat clouds 0.64 | 0.64, slab 0.83 | 0.85, all with flat clouds 1.44 | 0.71, all with slab
  1.66 | 0.94.

### Owed to the M4

Target: 60 fps at 1920x1080 at the preset its budget names. Release, four runs each, on a plugged-in machine
with nothing else on the GPU; record `sim.threads` from each report. The measuring command:

```
cargo run --release -p ludion-cli -- profile --scene <scene> --frames 120 --threads 8 [--quality <preset>] --json <out.json>
```

1. `examples/gallery/cloud-slab.yaml` at `medium` and `high` (`full` marches the clouds as `high` does; measure it
   once for the rest of the frame): `gpu_frame_ms`, `cloud_march`, `transparents`, `scene`, `shafts`.
2. The same scene with `mode: flat` (a scratch copy) and `examples/gallery/cloud-sky.yaml`, both at `full`: the
   baseline and the owed `cloud-sky` twin.
3. `Plan/artifacts/cloud-slab-worst-view.yaml` at `medium` and `high`.
4. The first frame of the slab scene in a fresh process, right after a build whose cloud shaders changed, and again
   warm: `load.gpu_upload_ms`, `load.first_frame_ms` and `load.renderer_init_ms` of a `--frames 1` report. The
   slab's compile and bake show in `gpu_upload_ms`; `first_frame_ms` does not move with them.
5. Decide the preset: the highest whose frame fits 16.7 ms in both item 1 (with fog and shafts) and item 3. If
   `medium` does not, the slab is not ready there: report it, do not raise the ceiling. Then write the `apple-m4`
   budget twin naming that preset.
6. Bless the macOS `cloud-slab` and `cloud-sky` goldens:
   `cargo run --release -p ludion-cli -- test --dir examples/gallery --filter cloud- --bless`.
7. `cargo nextest run -p ludion-renderer needs_gpu_the_cloud_shadow_matches_the_cpu_twin`. The earlier M5 failure was
   the test's own `f32` ground point, now `f64`; record the M4's result.
