# Plan: Volumetric clouds and a physical sky (evaluation)

> Status: **evaluation in progress; the atmosphere spike is in.** Nothing here is a shipped feature: the spike is drawn
> only under a dev-only environment variable, with no schema change.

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
- Both depend on constants alone, so they are computed once when the renderer is built.
- **Sky**: a march per pixel in the scene pass, 32 quadratic steps to the ground or the top, single scattering through
  the transmittance LUT plus the multi-scatter term. A ray that reaches the ground adds the Lambert planet there, lit by
  the sun through the air and by the multi-scatter term, so the sky below the horizon is not black. The sun is the scene's
  `DirectionalLight`; a scene without one keeps the gradient.
- **Disc**: the authored `sun_disc_size` and `sun_disc_intensity`, times the sun's colour, the transmittance along the
  ray and a limb darkening of 0.6. It reddens and sets.
- The flat cloud layer draws over it unchanged.

`SKY_GAIN` (`shaders/sky_atmosphere.wgsl`) is PI, from the mesh's Lambert convention. A textbook Lambert surface reflects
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

The whole delta is the sky's per-pixel march, so it grows with the sky's share of the screen. The two LUTs are computed
once and cost nothing per frame.

### A reduced tier for the M4

Replace the per-pixel march with a sky-view LUT of about 192×108 recomputed each frame, march it with 16 steps, and
shrink the multi-scatter LUT. The sky's cost then barely depends on the resolution. None of this is built.

### Exposed for the cloud spikes

`atmosphere.wgsl` is binding-free: `atmosphere_transmittance` gives the sunlight reaching any point and `atmosphere_sky`
the radiance along any ray. `Atmosphere` hands out the two LUT views to the rest of the renderer.

### Known gaps

- The IBL, the haze and aerial perspective still read the gradient, so the ground's lighting and the horizon haze do not
  match the new sky. The paper analysis of that is owed to the write-up.
- The cloud layer's `color` is authored against the gradient and does not follow the sun's height.
- Below the horizon the planet is the model's own Lambert ground; `sky_ground` is not used.

## Candidate: slab march

Not started: the 2D field extruded to a slab and marched per pixel.

## Candidate: full volumetric

Not started: a 3D density marched with its own lighting, over the same coverage field.

## Verdicts

None yet.
