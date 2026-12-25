# Plan: Volumetric clouds and a physical sky (evaluation)

> Status: **evaluation complete; verdicts in 2026-12-11** ([Verdicts](#verdicts)). The slab ships as `Clouds.mode: slab`
> (`Plan/cloud-sky.md` decision 19; shipped in wave 08a); the volume and its `LUDION_SPIKE_CLOUDS*` switches were
> removed; the atmosphere is the opt-in `Environment.sky: atmosphere`.

## Why

The sky is an authored three-colour gradient and the cloud layer is one flat plane (`Plan/cloud-sky.md`). Neither reaches
a photoreal sky: the gradient does not respond to the sun's height, and the plane has no thickness. Before any schema or
shipping code, each candidate is built as a throwaway spike, measured, and judged by eye.

## Evaluation rules

- Three spikes (physical atmosphere, slab march, full volumetric) behind a dev-only switch, with no schema change.
- The look target is photoreal within budget.
- Correct with no temporal state: test mode disables accumulation, and a frame at a given tick is reproducible.
- Two tiers: full on the pinned Windows GPU (RTX 3090), a reduced one at 60 fps 1080p on the M4. iOS keeps the flat
  layer.
- A volume is a mode of the same `Clouds`, and the 2D density field stays the source of truth for the ground shadow, the
  light shafts, the billboards and the ambient.
- The atmosphere is opt-in on `Environment` and driven by the `DirectionalLight`; the gradient stays the default.
- Two verdicts by the owner. The flat layer stays the default, and at most two cloud modes survive.
- The write-up weighs the stateless cost against what temporal reprojection would buy.

## Verdicts

Two independent questions: either answer works with either answer to the other. Costs are GPU time on the RTX 3090 at
1920x1080 over what the engine draws today (the gradient sky and the flat layer, 1.685 ms a frame on
`examples/gallery/cloud-sky.yaml`). The M4 figures are estimates; the slab's tier is built and measured on the 3090 only. The images are single
frames. The sheet rows labelled "away" look away from the sun with fog and shafts off; the others are the gallery
camera. Full numbers are in [Comparison: cost and look](#comparison-cost-and-look).

### Owner verdicts (2026-12-11)

- **Q1: flat + slab, ship it.** The slab becomes `Clouds.mode: slab` beside the flat layer. The volume stays in the code
  behind its dev switch, dormant until the slab has shipped; the owner then decides whether it is deleted or kept.
- **Slab ambient (decision 4 of wave 08a): a blend.** The slab's shaded side takes the sky's own colours for broken
  cloud and eases into `color` as the authored cover closes (0.5 to 0.9), so `color` is an overcast's radiance in both
  modes. This amends "lighting derived from sun and sky" for the slab's overcast; the atmosphere keeps its own ambient.
- **Q2: the atmosphere as an opt-in,** only together with the low-sun set (the sunset sky and the lighting that follows
  it). Not started.

### Q1, clouds

Should the engine ship a ray-marched cloud mode beside the flat layer, and which one?

| Option | RTX 3090 | M4, reduced tier (estimate) | Look | Known defects | Shipping |
|---|---|---|---|---|---|
| flat only | 0 | 0 | Crisp streaked sheet, thin at every angle; an overcast is one even grey. | No thickness. | Delete both marches. |
| flat + slab | +0.77 ms | about 0.5 ms | Soft domed masses; away from the sun, puffs with lit rims. | As evaluated: base 110 m (on the gallery) below the shadows' plane, and reads more covered than flat at low angles; both fixed in the shipped mode, and the halo arc seen near the sun at 21° was the shaft march's, fixed for both modes (the slab section below); 51 MiB. | A mode, a tier, a half-resolution pass. |
| flat + volume | +1.94 ms | about 0.7 to 1.0 ms | Rounded cumulus with shaded bases, more separate forms and finer edges than the slab; a darker overcast. | Faint vertical streaks; erosion gone below about 11° of elevation; the sun disc shows through thin spots; the reduced tier's 4 light steps have a visible bias; 51 MiB. | The same as the slab. |

Sheet: [`artifacts/volumetric-clouds-and-sky-q1-clouds.png`](artifacts/volumetric-clouds-and-sky-q1-clouds.png), columns
flat, slab, volume. Rows 1 and 2: sun at 21°, gradient then atmosphere. Rows 3 and 4: sun at 6°, the same pair. Rows 5
and 6: away from the sun at `cover` 0.3. Rows 7 and 8: away at `cover` 0.9.

- Toward the sun, under the gallery's fog and shafts (rows 1 to 4), the three differ least. The separation is in rows 5
  to 8.
- Under the atmosphere the two marches redden with a low sun and the flat layer does not (row 4). Their overcast there is
  a warm brown-grey (row 8).
- Neither march handles geometry reaching into the clouds, a camera at or above the cloud base, or aerial perspective on
  the clouds.

**What shipping takes**

*Flat only:* delete the slab and volume shaders, `cloud_slab.rs`, the `LUDION_SPIKE_CLOUDS*` switches and the cloud
march's ambient table. No schema, golden or budget change.

*Slab or volume*, the same list for either:

- **Schema:** a mode on `Clouds` (`mode: flat | slab`, or `flat | volume`), default `flat` and not serialized at the
  default, so existing scenes keep their bytes and `WorldHash` (`Plan/cloud-sky.md` decision 1). Thickness stays derived
  from `scale`. Schema snapshot re-bless.
- **A tier:** how much a box spends is a host setting, never scene content. The precedent is the shadow axes of
  `--quality` (`shadow_map_size`, `sun_cascades`, `pcf`; `ludion docs quality`): cloud axes for march resolution and
  step counts, where `full` and `high` draw the slab at half the extent, `medium` marches fewer steps, an override file
  can ask for more, and `low` is the flat layer. The preset does not follow the platform, so the M4's 60 fps holds at the preset its budget names.
- **The tier's march:** a `cloud_march` pass in the frame graph (built, `Plan/cloud-sky.md` decision 20), upsampled by a
  four-tap tent under the depth test.
- **iOS:** the flat layer.
- **Bakes** only when a scene asks for the mode, so a flat scene pays neither the 51 MiB nor the load time (not
  measured).
- **Proof:** a gallery golden and a budget on the RTX 3090, and their twins on the M4. `ludion docs clouds` and
  `quality`. The environment switches and the losing march deleted.

**The flat field stays under either march**: the ground shadow, shafts, billboards and overcast ambient keep reading it.
What shows:

- *Slab:* a cloud does not sit where its shadow says, because the slab is centred on `altitude`. Standing its base on
  `altitude`, as the volume does, would fix that; it is one offset, and its look has not been rendered. Do it as part of
  shipping.
- *Volume:* the base already is the shadows' plane. The faint outer ring of a shadow has no cloud above it, and 4.6 % of
  the ground is more than half shadowed under a cloud less than half opaque. No fix is proposed: judge it in motion.
- *Both:* `Clouds.color` still tints the overcast ambient, but does not shade the marched clouds, so an author tunes the
  ambient and the sky separately, and a dark marched overcast can sit over ground lit by a pale `color`.

**Recommendation (Planner, not a verdict):** flat + slab, with its base moved to `altitude`. Either march turns the
streaked sheet into clouds with form (rows 5 to 8), and the slab gets there for 0.77 ms against the volume's 1.94. It
also holds up better at the low step counts a reduced tier lives on (haze-free SSIM at 32 steps: 0.9815 against 0.9423,
each against its own reference). Choose the volume if its separate cumulus and darker overcast are the look you want:
its estimated reduced tier is only 0.2 to 0.5 ms dearer.

**Owner verdict:** see [Owner verdicts (2026-12-11)](#owner-verdicts-2026-12-11).

### Q2, sky

Should the physical atmosphere ship as an opt-in `Environment` mode beside the authored gradient?

| Option | RTX 3090 | M4 (estimate) | Look | Known defects | Shipping |
|---|---|---|---|---|---|
| gradient only | 0 | 0 | Three authored colours; the same sky at every sun height. | An author hand-tunes each time of day. | Delete the atmosphere spike. |
| add the atmosphere | +0.20 ms, growing with the sky's share of the screen | about 1.0 to 1.4 ms with the per-pixel march (the 5 to 7 times factor); the sky-view LUT tier is not estimated | Deeper blue overhead; the horizon and the sun's disc warm and redden as the sun sets. | Ground, ambient, haze and flat clouds stay at their authored colours at low sun; a thin brown band at the ground edge; `sky_ground` unused. | A mode, a sky-view LUT, and the sun, ambient and haze following. |

Sheet: [`artifacts/volumetric-clouds-and-sky-q2-sky.png`](artifacts/volumetric-clouds-and-sky-q2-sky.png), columns
gradient, atmosphere, with the flat cloud layer. Rows 1 to 3: sun at 21°, 6° and 1° (the reddening, and what fails to
redden with it). Row 4: 21° without clouds. Row 5: away from the sun at 21°, `cover` 0.54.

**What shipping takes**

*Gradient only:* delete the atmosphere shaders and `atmosphere.rs`. A marched cloud mode
then loses its atmosphere path and lights from the gradient.

*The atmosphere:*

- **Schema:** a sky mode on `Environment` (`sky: gradient | atmosphere`), default `gradient` and not serialized at the
  default, driven by the `DirectionalLight`. A scene without one keeps the gradient. Schema snapshot re-bless.
- **The rest of the frame follows the sun:** the minimum set of
  [Feeding IBL and aerial perspective from the atmosphere](#feeding-ibl-and-aerial-perspective-from-the-atmosphere).
  Without it, row 2's orange horizon sits over noon-coloured ground. This is most of the work.
- **A tier**, chosen as the cloud tier is (`--quality`, with the shadow axes as the precedent): the per-pixel march at
  `full`; a 192×108 sky-view LUT at 16 steps and a smaller multi-scatter LUT below.
  As built the table has no tier: one sky-view table (192×162, 32 steps, with a ground block) is drawn wherever the
  atmosphere is, because it stays within a level of the march and costs about 0.01 ms over the gradient on the 3090.
  The one tier is `Quality::atmosphere`, off at `low`: a gradient computed from the air (`ludion docs environment`).
- **iOS:** the gradient, unless the app's `ludion.toml` says `[ios] atmosphere = true`. Its three colours are computed
  from the air, and the authored ones are the night.
- **Proof:** a gallery golden at a low sun and a budget on both pinned boxes; existing goldens do not move.
  `ludion docs environment` (which states there is no physical mode), `lighting`, `clouds` and `quality`.

**Recommendation (Planner, not a verdict):** add it as an opt-in mode, and only together with the minimum low-sun set.
The sky alone costs 0.20 ms and is the one candidate that answers the sun's height by itself. Shipped without the rest it
makes sunsets look broken rather than better, so if that work is not wanted now, keep the gradient and delete the spike.

**Owner verdict:** see [Owner verdicts (2026-12-11)](#owner-verdicts-2026-12-11).

## Candidate: physical atmosphere

### Model

Hillaire 2020 with the Bruneton Earth values, in km (world units are metres, the planet's surface is `y = 0`):

| Term | Value |
|---|---|
| Ground and top radius | 6360, 6460 |
| Rayleigh scattering | (5.802, 13.558, 33.1)e-3 /km, scale height 8 km |
| Mie scattering, extinction | 3.996e-3, 4.40e-3 /km, scale height 1.2 km, g = 0.8 |
| Ozone absorption | (0.650, 1.881, 0.085)e-3 /km, a tent at 25 km, 30 km wide |
| Ground albedo | 0.3 |

- **Transmittance LUT**, 256×64 `rgba16float`, 40 steps.
- **Multi-scatter LUT**, 32×32, 64 directions, 20 steps, summed as the `1/(1 − f_ms)` series.
- **Ambient LUT**, 32×32 over (height, sun height): the mean sky radiance over the upper hemisphere, 64 directions of
  the sky march. The sky does not read it; the cloud march does.
- All three depend on constants alone, so they are computed once when the renderer is built.
- **Sky**: a march per pixel in the scene pass, 32 quadratic steps to the ground or the top, single scattering through
  the transmittance LUT plus the multi-scatter term. A ray that reaches the ground adds the Lambert planet there, lit by
  the sun through the air and by the multi-scatter term, so the sky below the horizon is not black. The sun is the scene's
  `DirectionalLight`; a scene without one keeps the gradient.
- **Disc**: the authored `sun_disc_size` and `sun_disc_intensity`, times the sun's colour, the transmittance along the
  ray and a limb darkening of 0.6. It reddens and sets.
- The flat cloud layer draws over it unchanged.

`SKY_GAIN` (`shaders/snippets/atmosphere.wgsl`) is PI, from the mesh's Lambert convention. A textbook Lambert surface reflects
`albedo / PI` of the irradiance; the engine's diffuse lobe drops that `/ PI` (`shaders/mesh.wgsl`), so a light's colour
times intensity is the sun's irradiance over PI. The march is per unit irradiance, so PI is what makes the sky agree with
the lit ground. A gain of 1 draws the sky PI times too dim: dusk under a 21 degree sun. The disc takes no gain; its
radiance is the authored `sun_disc_intensity`.

### Running it

Code: `shaders/snippets/atmosphere.wgsl`, `shaders/atmosphere_lut.wgsl`, `shaders/sky_atmosphere.wgsl` and
`atmosphere.rs`, all in `ludion-renderer`. A scene opts in with `sky: atmosphere` on its `Environment`.

```sh
cargo run --release -p ludion-cli -- render --scene examples/gallery/cloud-sky.yaml --width 1920 --height 1080 --out sky.png
cargo run --release -p ludion-cli -- profile --scene examples/gallery/cloud-sky.yaml --frames 120
```

### Cost

RTX 3090, 1920x1080, release, `examples/gallery/cloud-sky.yaml` (sky over a little more than 40 % of the frame, the flat
cloud layer on): medians of four 120-frame runs each, in ms.

| GPU | off | on | delta |
|---|---|---|---|
| frame | 1.676 | 1.880 | +0.203 |
| `transparents` (sky, billboards) | 0.244 | 0.445 | +0.202 |

The whole delta is the sky's per-pixel march, so it grows with the sky's share of the screen. The LUTs are computed
once and cost nothing per frame.

### A reduced tier for the M4

Replace the per-pixel march with a sky-view LUT of about 192×108 recomputed each frame, march it with 16 steps, and
shrink the multi-scatter LUT. The sky's cost then barely depends on the resolution. The table is built, at 32 steps and
for every preset (`dev-docs/renderer-medium.md`); it is refilled only when the sun's height or the altitude changes, and
the multi-scatter LUT keeps its size.

### Exposed for the cloud spikes

`atmosphere.wgsl` is binding-free: `atmosphere_transmittance` gives the sunlight reaching any point, `atmosphere_sky`
the radiance along any ray and `atmosphere_background` the drawn sky with its disc. `Atmosphere` hands out its ambient LUT
to the rest of the renderer; the sky bind group keeps the others.

### Known gaps

- The IBL, the haze and aerial perspective still read the gradient, so the ground's lighting and the horizon haze do not
  match the new sky ([analysis](#feeding-ibl-and-aerial-perspective-from-the-atmosphere)).
- The cloud layer's `color` is authored against the gradient and does not follow the sun's height.
- Below the horizon the planet is the model's own Lambert ground; `sky_ground` is not used. A faint band shows at the
  ground edge.

## Candidate: slab march

The flat layer's 2D field extruded into a horizontal slab and ray-marched per pixel in the sky draw. No history, no new
pass; the jitter is a function of the screen pixel alone.

### Model

- **Coverage bake**: the field's raw value (domain warp included, before `cover`/`softness`) over one 256-cell period, a
  2048² `rgba16float` with every mip computed at its own footprint. The drift offset, the seed and the remap are applied
  at lookup, so it stays stateless. A texel is 1/8 cell, so the field's two finest octaves are not in it.
- **Slab**: `1.0 · scale` thick, standing on `altitude`, the plane the ground shadows read. The plan's starting 1.5 closed
  most of the holes at the gallery camera's low angles.
- **Cover cut**: a ray at elevation `e` crosses `cos e / sin e` scales sideways through the slab and nearly always meets a
  mass, so the slab read more covered than the flat layer toward the horizon (clear share at cover 0.54, softness 0.2:
  0.03 at 10° against the flat layer's 0.31). The cause is geometry, not the field. Thinning the slab to `scale · dir.y`
  restores the share but turns low clouds into thin streaks; the cover is cut instead, by up to 20 % toward the horizon and
  on broken cover only (`Plan/cloud-sky.md` decision 19). The GPU test measures the clear share at 12° and cover 0.54 as
  0.22 with the cut and 0.04 without it; cover 0.75 and up stays closed.
- **Height profile**: a rounded base (over the lowest 15 %) and a top that tapers and climbs with how far inside a mass
  the point is (the same threshold over a ramp 0.15 wider), so masses dome.
- **Detail**: a 128³ `rgba8unorm` tileable noise (Perlin-Worley, and Worley fBm at two higher frequencies), one tile per
  `2 · scale`, drifting with the field. It is subtracted from the profile (0.6 and 0.25), and fades to its mean where a
  sample is coarser than the noise.
- **Extinction**: 0.04 /m at density 1.
- **Primary march**: 64 steps over the ray's path through the slab, cut at 40 km, start offset by interleaved gradient
  noise. It stops below 0.01 transmittance. Steps with no coverage cost one texture read.
- **Light march**: 6 steps toward the sun, the first `0.03 ·` thickness and each 1.7 times longer, then one coverage tap
  further out.
- **Phase**: two Henyey-Greenstein lobes (`g` 0.8 and −0.3, the back one weighted 0.3). Multiple scattering is
  Wrenninge's three octaves (energy ×0.7, extinction ×0.25, asymmetry ×0.5 each). The in-scattering is integrated
  analytically over each step. No powder term (not tried).
- **Light sources**: the sun's irradiance is `PI ·` its colour in both sky modes, through the transmittance LUT under the
  atmosphere. The ambient from above is the ambient LUT, or the gradient's colour two thirds of the way from horizon to zenith, rising from 15 % at the base to
  full at the top; a ground bounce (albedo 0.25, the sun dimmed by the cover) lights the base. Outside the atmosphere
  that sky ambient eases into `color` as the cover closes (below).
- **Horizon**: the march fades out as the flat layer does, and the band under it takes `color` by the cover.
- **Ambient (owner decision 2026-12-11)**: the light on the shaded side is the sky's, mixed toward `color` (0.75 at the
  base to 1.6 at the top) by `smoothstep(0.5, 0.9, cover)`. A sunless cover-1 zenith then reads 2 % under the flat
  layer's. Under the atmosphere sky the LUT ambient stays at every cover.
- A camera at or above the altitude draws no clouds, like the flat layer. An orthographic camera sees one direction, so
  the march does not jitter.

### Running it

Code: `shaders/sky_cloud_march.wgsl`, `shaders/sky_cloud_layer.wgsl`, `shaders/snippets/slab_sky.wgsl`, `shaders/snippets/cloud_march.wgsl`, `shaders/cloud_bake.wgsl` and `cloud_slab.rs`.

A scene opts in with `mode: slab` on its `clouds`; the march is 64 steps with 6 toward the sun and a jitter. The dev
switches that remain: `LUDION_SPIKE_CLOUDS=volume` draws every layer as the volume (with `_STEPS`, `_JITTER`,
`_LIGHT_STEPS` and `_SKIP` for the volume only). `sky: atmosphere` draws the sky from the atmosphere under flat, slab
and volume. The look kit (`.exarch/spikes/cloud-look/`) selects the slab through `<scene>-slab.yaml`.
(The volume and its switches have since been removed.)

```sh
cargo run --release -p ludion-cli -- render --scene examples/gallery/cloud-sky.yaml --width 1920 --height 1080 --out sky.png
cargo run --release -p ludion-cli -- profile --scene examples/gallery/cloud-sky.yaml --frames 120 --render-size 1920x1080
```

### Cost

RTX 3090, 1920x1080, release, `examples/gallery/cloud-sky.yaml` (sky over 46 % of the frame): medians of four 120-frame
runs, the configurations interleaved, in ms of GPU.

| Configuration | frame | `transparents` |
|---|---|---|
| flat, gradient | 1.688 | 0.245 |
| slab, gradient | 2.451 | 1.007 |
| flat, atmosphere | 1.888 | 0.447 |
| slab, atmosphere | 2.668 | 1.222 |
| slab, gradient, `cover: 0.9` | 2.303 | 0.860 |

The slab adds 0.76 to 0.78 ms over the flat layer, in either sky. It grows with the sky's share of the screen. More cover
is cheaper: rays turn opaque sooner.

### Memory

Coverage 42.7 MiB (2048² with mips), detail 8 MiB, ambient LUT 8 KiB. The bakes run once, the first frame a scene
draws a slab (or the volume). On the RTX 3090 at 1080x1080, submit and wait, the first slab frame takes 12.1 ms (median of 12 runs, against 5.0 ms steady) in a
renderer that has already drawn flat frames, so the bake is about 7 ms.
In a fresh process (12 runs each, driver shader cache warm) the first frame takes 13.3 ms for the slab (12.2 to 22.2)
against 8.0 ms for flat (7.2 to 12.0), 5 ms apart; the box was noisier in the second half of the runs. A player's first launch also pays the driver's compile of the slab's pipelines, which these
runs could not show. Forced by a per-run salt in one shader at a time (ten fresh processes each, 1920x1080), that
compile explains the 150 ms once seen after a shader change. The bake's compute pipelines cost about 98 ms inside the
first slab frame and the atmosphere tables' about 50 ms, so a cold first slab frame takes about 163 ms against 25 ms
with a warm driver cache; the cost sits in `load.gpu_upload_ms`, not `first_frame_ms`, and nothing is deferred to
first use. A gradient sky samples none of those tables, so they are now built only under the atmosphere sky: a cold first
slab frame takes about 119 ms against 22 ms warm, and a running scene switched from flat to slab hitches by about
100 ms cold, 8 ms warm, and not at all once one slab frame has been drawn. The
earlier attempt changed only a draw shader: the slab's two render pipelines are built with every other at renderer
start, for flat scenes too, and cost 7 ms warm and 86 ms cold there. Revisit that when a game's start time matters.
As shipped (the slab on `cloud-slab.yaml`
against `cloud-sky.yaml`, 1920x1080, two interleaved runs each), the sky draw goes from 0.245 to 1.130 ms, +0.885 ms.

### Stability and grain

- No frame term anywhere: a tick renders the same every time, and the noise pattern is fixed on screen while the clouds
  move under it.
- Mean difference between consecutive ticks (0 to 3), sky pixels, 8-bit levels: flat 0.027, slab 0.015 (gradient);
  flat 0.029, slab 0.016 (atmosphere). With fog and shafts off: flat 0.071 and slab 0.030 (gradient), 0.068 and 0.035
  (atmosphere); the slab's largest single-pixel step is 12 levels against the flat layer's 6. No flicker was seen in the
  strips.
- Without jitter, 64 steps show faint contour stripes on the lit edges; with it they become a fine dither. At 32 steps
  the dither reads as a diagonal weave on the edges.
- At a 1 degree sun the sky shows faint concentric rings. They go away with `shafts: 0`: they are the existing shaft
  march's, plainer over the slab's smooth sky than over the flat layer.

Error against a 256-step march without jitter, gradient sky, authored sun, one tick, sky pixels only (8-bit levels; SSIM
over luma in an 11×11 window):

| March | MAE, scene | SSIM, scene | MAE, no haze | SSIM, no haze | worst 0.1 %, no haze | `transparents` ms |
|---|---|---|---|---|---|---|
| 64 steps, jitter | 0.115 | 0.9987 | 0.271 | 0.9961 | 10 | 1.007 |
| 64 steps, none | 0.120 | 0.9986 | 0.284 | 0.9961 | 10 | 0.851 |
| 32 steps, jitter | 0.367 | 0.9943 | 0.884 | 0.9815 | 32 | 0.575 |
| 32 steps, none | 0.363 | 0.9947 | 0.879 | 0.9828 | 34 | not measured |
| 256 steps, none (reference) | 0 | 1 | 0 | 1 | 0 | 3.133 |

The scene's fog and shafts veil the sky; "no haze" is the same scene with both off. The jitter barely changes the error
and costs 0.16 ms (neighbouring pixels stop sharing texels): it trades stripes for dither. What temporal state would
buy is in [The stateless cost](#the-stateless-cost).

### The slab's quality tier (built; the M4 column stays an estimate)

`Clouds.mode: slab` has a tier (`Plan/cloud-sky.md` decision 20): the march runs in its own `cloud_march` pass at
half the render extent, 40 to 64 steps and 6 light steps, and the sky draw composites it at full resolution through a
four-tap tent inside its own depth test; `low` draws the flat layer. Measured on the RTX 3090 at 1080p, `cloud_march`
plus `transparents` (`cloud-slab` | `away-0.54`, the worst sky scene): `full` and `high` (0.5, 64/6) 0.56 | 0.87 ms,
`medium` (0.5, 40/6) 0.40 | 0.61, against 1.11 | 2.48 for the full-resolution draw at 64 steps. Against a
supersampled reference, `high` and `medium` score SSIM 0.9971 and 0.9963 on `away-0.54` (sky only); the coverage
footprint matters more than the resolution (decision 20). **M4 estimate, not a measurement:** at 5 to 7 times the
3090's GPU time (the ratio two budgeted scenes show), `full` and `high` would take about 2.8 to 3.9 ms on
`cloud-slab` and 4.4 to 6.1 ms on a view filled with sky, `medium` 2.0 to 2.8 and 3.1 to 4.3 ms. The ratio comes from
scenes that are not march-bound, so the figure is loose; it is to be replaced on the pinned M4.

### Limits

- Geometry that reaches into the slab is not handled: the clouds are drawn only where no geometry was written.
- No aerial perspective on the clouds.
- The ground shadow, shafts, billboards and ambient still read the flat field at `altitude`, where the slab's base now
  stands, so a cloud's shadow falls from its base; a shadow's darkness is not the slab's optical depth.
- The cover cut keeps the share of clear sky near the flat layer's at low angles, but it is a fit, not physics.
- The halo arc near the sun at 21° was not the slab's: it was the shaft march, whose share jumped where the eye ray
  passes the layer's plane and was smeared along the whole ray (the dark eye at the sun, rings that moved with the
  spacing). The flat layer had it too, hidden by its busier sky. One rule in shared code fixed both
  (`Plan/cloud-sky.md` decision 9); it cost the shaft march 0.83 to 0.85 ms on `cloud-sky` at 1080p.

### Shared with the volumetric spike

`cloud_march.wgsl` (binding-free): `slab_interval`, `cloud_march_jitter`, `cloud_coverage` and its LOD, `slab_density`,
`slab_light_depth`, `cloud_phase_hg`, `slab_sun_scatter`. `CloudSlab` holds the bind group over the coverage and detail
textures, `Atmosphere` the ambient LUT.

## Candidate: full volumetric

A deep layer standing on `altitude`, shaped by height profiles over the 2D field and carved by 3D noise, ray-marched per
pixel in the sky draw. Stateless: no history, no new pass, no new texture, binding or bake; the jitter is a function of
the screen pixel alone.

### Model

- **Layer**: bottom at `altitude`, `3.0 · scale` thick (660 m on the gallery). The cloud base is the plane the ground
  shadow is cast from.
- **Weather**: the slab's coverage bake and remap. A second read four mips up (about 2 base cells) gives the *regional*
  coverage, and the type is `(1 − 0.7·regional) · (1 − cover²) · 1.3`, clamped: 0 stratus, 0.5 stratocumulus,
  1 cumulus. Isolated cells stay cumulus, broad fields and high cover flatten.
- **Height profile**, over the layer's depth: stratus fills 0 to 0.25, stratocumulus 0 to 0.45, cumulus up to a ceiling
  of `0.2 + 0.8 · dome · (0.3 + 0.7·saturate(1.5·regional))`, so a mass's top climbs with how far inside it a point is and
  with its breadth. Without the breadth term small cells stood as thin spires at `cover: 0.3`.
- **Base shape**: the detail volume's Perlin-Worley remapped by its Worley fBm, stretched `(x − 0.62) · 3`, one tile per
  `4 · scale`. The noise leaves at least 0.25 of the profile (0.6 for stratus). Density is
  `shape · profile − (1 − coverage)`.
- **Erosion**: the same volume's G/B fBm, one tile per `1 · scale`, wispy at the base and billowy above, remapping away
  up to 0.55 of the density at the edges. The plan's starting tile of `0.5 · scale` has a 14 m lattice, too fine for the
  march to keep at the gallery's elevations.
- Both noises fade to their mean where a sample's footprint (the longer of the step and the pixel) outgrows their
  lattice. Every tile divides the 256-cell period.
- **Extinction**: 0.03 /m at density 1; stratus density is doubled, or an overcast lets the sun through as a white glare.
  The slab's 0.04 read flat and grey over this depth, 0.02 washed the forms out.
- **Primary march**: 128 uniform steps over the ray's path, cut at 40 km, start offset by interleaved gradient noise,
  stopping below 0.01 transmittance. A step with no coverage costs one 2D read.
- **Light march**: 8 steps toward the sun, each 1.5 times longer than the last and together one thickness; erosion on the
  first half; then one coverage tap further out.
- **Phase and multiple scattering**: the slab's two lobes and three octaves. No extra octave.
- **Powder**: tried and left off. Schneider's `1 − exp(−2·depth)`, faded toward the sun, moves no pixel by more than
  1/255 in either sky: from the ground, every sample that reaches the eye is already deep from the sun, where the term is
  1. (With the exponent forced to 0.02 it moves the sky by 22 levels, so it is wired.)
- **Ambient**: the slab's sky and ground-bounce sources, graded by the height within the local cloud, and reduced low in a
  cloud by up to half where the regional coverage is high. Sun irradiance as the slab.
- **Output and horizon**: the slab's composite. A camera at or above the bottom draws no clouds.
- **Empty-space skip** (opt-in, off): coarse steps of four fine ones that test coverage alone, fine from the last empty
  coarse sample, coarse again after 6 empty fine samples, at most `2 · steps` iterations.

### Running it

Code: `shaders/sky_volume.wgsl`, `shaders/snippets/cloud_march.wgsl`, `shaders/cloud_bake.wgsl` and `cloud_slab.rs`.
(Since removed: `sky_volume.wgsl` and the `LUDION_SPIKE_CLOUDS*` switches below.)

```sh
export LUDION_SPIKE_CLOUDS=volume         # under either Environment.sky
export LUDION_SPIKE_CLOUDS_STEPS=128      # primary steps (default 128)
export LUDION_SPIKE_CLOUDS_JITTER=1       # 0 turns the start offset off
export LUDION_SPIKE_CLOUDS_LIGHT_STEPS=8  # steps toward the sun (default 8)
export LUDION_SPIKE_CLOUDS_SKIP=1         # the empty-space skip (default off)
cargo run --release -p ludion-cli -- render --scene examples/gallery/cloud-sky.yaml --width 1920 --height 1080 --out sky.png
cargo run --release -p ludion-cli -- profile --scene examples/gallery/cloud-sky.yaml --frames 120
```

`profile` always renders at 1920x1080 and ignores `--render-size`; `--scale 0.5` marches at 960x540.

### Cost

RTX 3090, 1920x1080, release, `examples/gallery/cloud-sky.yaml` (sky over 46 % of the frame): medians of four 120-frame
runs, the configurations interleaved, in ms of GPU.

| Configuration | frame | `transparents` |
|---|---|---|
| flat, gradient | 1.685 | 0.245 |
| slab, gradient | 2.452 | 1.007 |
| volume, gradient | 3.622 | 2.162 |
| volume with skip, gradient | 3.786 | 2.325 |
| flat, atmosphere | 1.895 | 0.449 |
| slab, atmosphere | 2.664 | 1.221 |
| volume, atmosphere | 3.849 | 2.376 |
| volume with skip, atmosphere | 4.008 | 2.537 |
| volume, gradient, `cover: 0.9` | 2.511 | 1.069 |
| volume with skip, gradient, `cover: 0.9` | 2.514 | 1.072 |
| volume, gradient, `cover: 0.3` | 2.359 | 0.918 |
| volume with skip, gradient, `cover: 0.3` | 2.277 | 0.837 |

The volume adds 1.94 to 1.95 ms over the flat layer, about 2.5 times the slab's addition. Broken cloud is its worst case:
heavy cover turns rays opaque sooner, and thin cover leaves most steps with one read. The skip **costs** 0.16 ms on the
gallery, saves 0.08 ms at `cover: 0.3` and is neutral at 0.9: the uniform march already crosses empty sky with one 2D
read per step.

### Memory

Nothing new: the slab's coverage (42.7 MiB), detail (8 MiB) and the ambient LUT.

### Stability and grain

- No frame term: two renders of one tick are identical.
- Mean difference between consecutive ticks (0 to 3), sky pixels, 8-bit levels: 0.012 (gradient) and 0.013 (atmosphere),
  against the flat layer's 0.027 and 0.029. With fog and shafts off: 0.022 and 0.023 against 0.071 and 0.068, largest
  single-pixel step 6 and 2 levels. The skip gives the same figures. No flicker or crawling was seen in the strips.

Error against a 512-step march without jitter at the same light steps, gradient sky, authored sun, one tick, sky pixels
(8-bit levels; SSIM over luma in an 11×11 window):

| March (8 light steps) | MAE, scene | SSIM, scene | MAE, no haze | SSIM, no haze | worst 0.1 %, no haze | `transparents` ms |
|---|---|---|---|---|---|---|
| 32 steps, jitter | 0.732 | 0.9880 | 2.247 | 0.9423 | 84 | 0.710 |
| 64 steps, jitter | 0.324 | 0.9960 | 0.947 | 0.9825 | 51 | 1.157 |
| 128 steps, jitter | 0.138 | 0.9985 | 0.376 | 0.9945 | 22 | 2.162 |
| 128 steps, none | 0.139 | 0.9985 | 0.376 | 0.9945 | 22 | 1.811 |
| 128 steps, jitter, skip | 0.138 | 0.9985 | 0.376 | 0.9945 | 22 | 2.325 |
| 192 steps, jitter | 0.080 | 0.9991 | 0.207 | 0.9973 | 7 | 3.201 |
| 512 steps, none (reference) | 0 | 1 | 0 | 1 | 0 | 7.562 |

| Light steps (128 primary), against 512 / 16 | MAE, scene | SSIM, scene | MAE, no haze | SSIM, no haze | `transparents` ms |
|---|---|---|---|---|---|
| 4 | 0.813 | 0.9966 | 2.710 | 0.9869 | 1.334 |
| 8 | 0.194 | 0.9982 | 0.577 | 0.9940 | 2.162 |
| 16 | 0.138 | 0.9985 | 0.376 | 0.9945 | 4.098 |
| 512 / 16 (reference) | 0 | 1 | 0 | 1 | 13.263 |

The skip matches the uniform march (mean difference 0.000 levels, largest 8). The large errors are not grain but sit on
the rims of holes: the footprint follows the step length, so a coarser march fades the erosion and a hole changes shape
(at 32 steps one is about three times as long). The jitter changes the error by nothing measurable at 128 steps and costs
0.35 ms.

What temporal state would buy is in [The stateless cost](#the-stateless-cost).

### A reduced tier for the M4 (estimate, not built)

A half-resolution march in a pass of its own with a depth-free upsample, 48 primary and 4 light steps, one erosion
octave and a 1024² coverage (10.7 MiB). Measured proxy on the 3090, `--scale 0.5` with 48/4 steps and everything else
unchanged: `transparents` 0.194 against the flat layer's 0.072 (gradient), 0.251 against 0.121 (atmosphere), so about
0.12 to 0.13 ms for the march. At 5 to 7 times on the M4 that is 0.6 to 0.9 ms, plus about 0.1 ms for the upsample:
**about 0.7 to 1.0 ms**. The 4 light steps carry a visible bias (the table above), and 48 primary steps sit between the
32 and 64 rows.

### Limits

- Geometry that reaches into the layer is not handled: clouds are drawn only where no geometry was written.
- No aerial perspective on the clouds.
- A camera at or above `altitude` draws no clouds, and the layer is three scales deep, so mountains and flight are out.
- The ground shadow, shafts, billboards and ambient still read the flat field. Over a 6 km square of the gallery's field
  the flat coverage averages 0.66 and the volume's vertical opacity 0.59 (mean absolute difference 0.08). Where the field
  is full the volume is 0.97 opaque; at coverage 0.5 to 0.98, 0.77; below 0.5, 0.02, so the faint outer ring of a shadow
  has no cloud above it. 4.6 % of the ground is more than half shadowed under a cloud less than half opaque; the reverse
  does not occur.
- Erosion needs steps finer than its 27 m lattice: at 128 steps it is whole above about 22 degrees of elevation and gone
  below about 11.

### Look items (for the owner)

- Away from the sun it reads as rounded cumulus with shaded bases; `cover` runs from separate puffs (0.3) through broken
  cumulus (0.54) to a stratus ceiling (0.9).
- The slab is close to it in that view, and its lit rims are brighter. The volume has more separate forms and finer
  edges, and its overcast is darker than both the slab's and the flat layer's.
- Toward the sun, under the gallery's fog and shafts, it differs little from the slab: more form, less bright rim.
- Thin spots let the sun disc through where the slab hides it.
- Faint vertical streaks in some masses (a 2D field extruded upward).
- At a 1 degree sun the shaft march's rings show, as over the slab.

## Comparison: cost and look

RTX 3090 at 1920x1080 at the evaluation's full-resolution settings; the M4 column is an estimate of a reduced tier (the
slab's is built since: see its Cost section).

| Layer | frame ms, gradient / atmosphere | over flat | M4 reduced tier, over flat | extra memory | SSIM at default steps, scene / no haze | Look |
|---|---|---|---|---|---|---|
| flat | 1.685 / 1.895 | 0 | 0 | none | exact (no march) | Crisp streaked sheet; thin at every angle. |
| slab | 2.452 / 2.664 | +0.77 / +0.77 | about 0.5 ms | 51 MiB | 0.9987 / 0.9961 (against 256) | Soft domed masses; reads more covered than flat. |
| volume, uniform | 3.622 / 3.849 | +1.94 / +1.95 | about 0.7 to 1.0 ms | 51 MiB | 0.9985 / 0.9945 (against 512) | Deep cumulus with shaded bases; type follows the field. |
| volume, skip | 3.786 / 4.008 | +2.10 / +2.11 | no better than uniform | 51 MiB | 0.9985 / 0.9945 (against 512) | As uniform. |

Images: [`artifacts/volumetric-clouds-and-sky-q1-clouds.png`](artifacts/volumetric-clouds-and-sky-q1-clouds.png) and
[`artifacts/volumetric-clouds-and-sky-q2-sky.png`](artifacts/volumetric-clouds-and-sky-q2-sky.png), laid out under
[Verdicts](#verdicts).

## Feeding IBL and aerial perspective from the atmosphere

Paper analysis; none of it is built. Under the atmosphere spike only the sky answers the sun's height. The ground, the
image-based lighting, the haze and the flat clouds keep their authored colours at a low sun, so they do not redden.
Costs below are estimates of order of magnitude, not measurements. File paths are in `ludion-renderer` unless named.

| Consumer | Reads today | Would read | Cost (estimate) | What breaks |
|---|---|---|---|---|
| Direct sun: surfaces, billboards, shafts, the clouds' sun scatter, GI bounce | The `DirectionalLight`'s authored `color · intensity` | The same, times the atmosphere's transmittance toward the sun | One 40-step integral on the CPU per frame: microseconds | The authored colour becomes the sun above the air. A hand-warmed sunset reddens twice, and noon dims and warms (about 0.87 in green and 0.76 in blue at the zenith, from the coefficients above). |
| IBL cubes (`ibl.rs`, `shaders/ibl.wgsl`) | `sky_gradient` over the three sky colours, cached by those colours | A small sky cube drawn from the atmosphere, through the existing `prefilter_cube` path; irradiance needs a cube-source variant of its pass | A bake per change of the sun, so every frame under a moving one: 0.1 to 1 ms on the 3090 | The three sky colours stop lighting the scene; `ibl_intensity` may need retuning. |
| Haze (`shaders/composite.wgsl`) | `L_ambient = mix(fog_color, sky_gradient(view_dir), fog_sky)` | A sky-view LUT along `view_dir`, the one the reduced sky tier draws | The 192×108 LUT: under 0.05 ms | `fog_color` stays authored, so only the `fog_sky` share reddens. A downward ray must not pick up the planet's ground. |
| Flat clouds (`shaders/sky.wgsl`, `shaders/snippets/clouds.wgsl`, `clouds.rs`) | Authored `color` plus the sun's scatter; the overcast ambient blends toward `color` | `color` times the ambient LUT at this sun height over its value at a high sun; the scatter follows the direct sun | A texture read | `color` becomes the colour under a high sun. |
| Reflection probes (`probe_store.rs`, `probe_shade.rs`) | Captures hold geometry only; the relight scales them by the live irradiance cube; the entry key hashes the environment and the sun | Nothing new: they follow the IBL cubes and the sun | A moving sun re-captures, as an authored change does today | Exported probe entries match the sun they were baked under. |
| The sim's `light_exposure` query (`light_model.rs`; `light_exposure.rs` in `ludion-engine`) | The authored sun and the CPU twin of `sky_gradient` | The same transmittance and a CPU twin of the sky's irradiance | CPU only; the irradiance twin is the larger piece of work | Query answers change in an atmosphere scene. The twins must be bit-exact (`ludion_core::math`). |

- **The sky draw and its disc keep the untransmitted sun.** The atmosphere march applies transmittance itself, so feeding
  it the attenuated sun would count the air twice.
- **Statelessness holds.** The transmittance, multi-scatter and ambient tables come from constants; the sky-view LUT, the
  cubes and the sun factor are functions of this frame's sun. A bake may be cached by the sun it was made for, but an
  older sun's bake is never reused, or a frame would depend on its history. Quantizing the sun's direction before it
  reaches the bake is allowed.
- **Goldens:** only atmosphere scenes move, and the mode is opt-in.
- **Aerial perspective** on geometry would be Hillaire's froxel volume (about 32³, rebuilt each frame, one read per
  fogged pixel; about 0.05 ms on the 3090). Real air removes only a few percent over the few kilometres of a game level
  (about 5 % in green at 3 km from the coefficients above), far less than the gallery's authored fog (0.0008 /m). It is
  not needed for a low sun to read correctly.

**The minimum set** for a low sun to read correctly: the transmitted direct sun (with the sim query's twin), the IBL
cubes from the atmosphere, the haze from the sky-view LUT, and the flat clouds' `color` factor. It is part of the
shipping cost of Q2's atmosphere option.

## The stateless cost

Every candidate draws each frame from that frame's inputs alone. The alternative is temporal reprojection: march a
sixteenth of the pixels each frame and reuse the rest from history, at an estimated march/16 plus a 0.1 to 0.2 ms
reprojection pass.

| Candidate | Default steps | SSIM, scene / no haze | Cost over today | Steps accumulation might allow | With 1/16 reprojection (estimate) | Saving, 3090 | Saving, M4 full tier |
|---|---|---|---|---|---|---|---|
| flat | no march | exact | 0 | not applicable | not applicable | none | none |
| atmosphere | 32 | not measured | 0.20 ms | not applicable: the sky-view LUT is the stateless lever | not applicable | none | none |
| slab | 64 | 0.9987 / 0.9961 (against 256) | 0.77 ms | 32 or fewer, without the weave | 0.15 to 0.25 ms | about 0.5 to 0.6 ms | about 3 to 4 ms |
| volume | 128, 8 light | 0.9985 / 0.9945 (against 512) | 1.94 ms | 64 or fewer (not tried) | 0.2 to 0.3 ms | about 1.6 to 1.7 ms | about 8 to 11 ms |

The M4 column applies the 5 to 7 times factor to a full tier (about 4 to 5 ms for the slab, 10 to 14 ms for the volume).
Reprojection is what would put a full-tier volume on the M4; the stateless reduced tiers reach about 0.5 ms and 0.7 to
1.0 ms by giving up resolution and steps instead. For the volume, bringing the worst 0.1 % of the haze-free pixels from
22 levels to 7 takes 192 steps and another 1.0 ms.

Statelessness buys that a tick reproduces exactly, that test mode needs no special case and marches what a game does,
and that there is no ghosting or disocclusion to handle. [`temporal-rendering.md`](temporal-rendering.md) (deferred)
weighs these savings against that, and records the trigger.
