# Plan: Volumetric clouds and a physical sky (evaluation)

> Status: **evaluation in progress; the atmosphere and slab-march spikes are in.** Nothing here is a shipped feature:
> each spike is drawn only under a dev-only environment variable, with no schema change.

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
`atmosphere.rs`, all in `ludion-renderer`. The switch is read once, when the renderer is built.

```sh
export LUDION_SPIKE_ATMOSPHERE=1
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
shrink the multi-scatter LUT. The sky's cost then barely depends on the resolution. None of this is built.

### Exposed for the cloud spikes

`atmosphere.wgsl` is binding-free: `atmosphere_transmittance` gives the sunlight reaching any point, `atmosphere_sky`
the radiance along any ray and `atmosphere_background` the drawn sky with its disc. `Atmosphere` hands out the LUT views
to the rest of the renderer.

### Known gaps

- The IBL, the haze and aerial perspective still read the gradient, so the ground's lighting and the horizon haze do not
  match the new sky. The paper analysis of that is owed to the write-up.
- The cloud layer's `color` is authored against the gradient and does not follow the sun's height.
- Below the horizon the planet is the model's own Lambert ground; `sky_ground` is not used.

## Candidate: slab march

The flat layer's 2D field extruded into a horizontal slab and ray-marched per pixel in the sky draw. No history, no new
pass; the jitter is a function of the screen pixel alone.

### Model

- **Coverage bake**: the field's raw value (domain warp included, before `cover`/`softness`) over one 256-cell period, a
  2048² `rgba16float` with every mip computed at its own footprint. The drift offset, the seed and the remap are applied
  at lookup, so it stays stateless. A texel is 1/8 cell, so the field's two finest octaves are not in it.
- **Slab**: `1.0 · scale` thick, centred on `altitude`. The plan's starting 1.5 closed most of the holes at the gallery
  camera's low angles.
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
  full at the top; a ground bounce (albedo 0.25, the sun dimmed by the cover) lights the base.
- **Horizon**: the march fades out as the flat layer does, and the band under it takes `color` by the cover. `color` does
  not shade the slab.
- A camera at or above the slab's bottom draws no clouds.

### Running it

Code: `shaders/sky_slab.wgsl`, `shaders/snippets/cloud_march.wgsl`, `shaders/cloud_bake.wgsl` and `cloud_slab.rs`.

```sh
export LUDION_SPIKE_CLOUDS=slab        # with or without LUDION_SPIKE_ATMOSPHERE=1
export LUDION_SPIKE_CLOUDS_STEPS=64    # primary steps (default 64)
export LUDION_SPIKE_CLOUDS_JITTER=1    # 0 turns the start offset off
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

Coverage 42.7 MiB (2048² with mips), detail 8 MiB, ambient LUT 8 KiB. The bakes run once when the renderer is built.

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
and costs 0.16 ms (neighbouring pixels stop sharing texels): it trades stripes for dither. What temporal reprojection
would buy here is the step from 64 to 32 steps or fewer without the weave, so at most about 0.4 to 0.6 ms on the 3090.

### A reduced tier for the M4 (estimate, not built)

A half-resolution march in a pass of its own with a depth-free upsample, 32 primary and 3 light steps, a 1024² coverage
(10.7 MiB) and one detail octave. From the 3090's 0.76 ms: a quarter of the pixels, 0.43 for 32 steps (measured), about
0.6 for the shorter light march and detail (guessed), so about 0.05 ms. Two scenes budgeted on both boxes (`rain-heavy`,
`render-views`) take 5 to 7 times the 3090's GPU time on the M4, giving about 0.35 ms for the march and 0.1 ms for the upsample: **about 0.5 ms**. The full
tier would be about 4 to 5 ms there.

### Limits

- Geometry that reaches into the slab is not handled: the clouds are drawn only where no geometry was written.
- No aerial perspective on the clouds.
- The ground shadow, shafts, billboards and ambient still read the flat field at `altitude`. The slab's base is half a
  thickness lower, so seen from the ground a cloud does not sit exactly where its shadow's caster would, and a shadow's
  darkness is not the slab's optical depth.
- At low elevations a ray crosses several masses, so the sky reads more covered than the flat layer's.

### Left for the volumetric spike

`cloud_march.wgsl` (binding-free): `slab_interval`, `cloud_march_jitter`, `cloud_coverage` and its LOD, `slab_density`,
`slab_light_depth`, `cloud_phase_hg`, `slab_sun_scatter`. `CloudSlab` hands out the coverage and detail views,
`Atmosphere` the ambient LUT.

## Candidate: full volumetric

Not started: a 3D density marched with its own lighting, over the same coverage field.

## Verdicts

None yet.
