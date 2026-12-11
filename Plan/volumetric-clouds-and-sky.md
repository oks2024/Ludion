# Plan: Volumetric clouds and a physical sky (evaluation)

> Status: **all three spikes are in and measured; the owner's verdicts are owed.** Nothing here is a shipped feature:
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

```sh
export LUDION_SPIKE_CLOUDS=volume         # with or without LUDION_SPIKE_ATMOSPHERE=1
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

### The stateless cost

The stateless volume is close to its reference (SSIM 0.9985 in the scene) at 128 primary and 8 light steps, for 1.9 ms
over the flat layer on the 3090; bringing the worst 0.1 % of the haze-free pixels from 22 levels to 7 takes 192 steps
and another 1.0 ms. A 1/16 temporal
reprojection would march a sixteenth of the pixels each frame: about 0.12 ms of march, plus a reprojection pass estimated
at 0.1 to 0.2 ms, so 0.2 to 0.3 ms in all. It would buy about 1.6 to 1.7 ms on the 3090, and at the 5 to 7 times factor
below about 8 to 11 ms on the M4, where it is the difference between a full-tier volume (about 10 to 14 ms) and none. The
price is history in the renderer: ghosting, disocclusion handling, and a test mode that still has to march every pixel.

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

Draft, for the verdict. RTX 3090 full tier at 1920x1080; the M4 column is an estimate of a reduced tier that is not
built.

| Layer | frame ms, gradient / atmosphere | over flat | M4 reduced tier, over flat | extra memory | SSIM at default steps, scene / no haze | Look |
|---|---|---|---|---|---|---|
| flat | 1.685 / 1.895 | 0 | 0 | none | exact (no march) | Crisp streaked sheet; thin at every angle. |
| slab | 2.452 / 2.664 | +0.77 / +0.77 | about 0.5 ms | 51 MiB | 0.9987 / 0.9961 (against 256) | Soft domed masses; reads more covered than flat. |
| volume, uniform | 3.622 / 3.849 | +1.94 / +1.95 | about 0.7 to 1.0 ms | 51 MiB | 0.9985 / 0.9945 (against 512) | Deep cumulus with shaded bases; type follows the field. |
| volume, skip | 3.786 / 4.008 | +2.10 / +2.11 | no better than uniform | 51 MiB | 0.9985 / 0.9945 (against 512) | As uniform. |

Images (scratch, not committed): `.build/spikes/volume/sheet-<sun>-<sky>.png` (flat, slab and volume side by side; suns
at 60, 21, 6 and 1 degrees), `sheet-away-by-cover.png` (looking away from the sun at `cover` 0.3, 0.54 and 0.9) and
`strip-<sky>-volume-<ticks>.png`.

## Verdicts

None yet.
