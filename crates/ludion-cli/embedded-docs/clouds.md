---
description: The Environment cloud layer: its fields, cloud shadows, shafts, overcast light and limits
---

# Clouds

**Scope:** `Environment.clouds`, one procedural layer that the sky draws and the lighting reads. The
sky gradient and image-based lighting under it are `ludion docs environment`; the sun is
`ludion docs lighting`; fog and light shafts are `ludion docs atmosphere`.

## The loop

```
ludion check-scene scene.yaml
ludion render --scene scene.yaml --out sky.png
ludion render --scene examples/gallery/cloud-sky.yaml --frames 0,300,600,900 --width 1920 --height 270 --out strip.png
```

The strip has one labelled cell per tick listed, so the drift reads across it.
`examples/gallery/cloud-sky.yaml` is open ground under broken cloud, with fog and shafts on.

## Format

`clouds` is a field of `Environment`, absent by default. `clouds: {}` takes every default:

```yaml
      Environment:
        clouds: {}
```

Every field written out:

```yaml
      Environment:
        clouds:
          cover: 0.5
          scale: 400.0
          softness: 0.5
          drift:
            - 3.0
            - 1.0
          color:
            - 0.45
            - 0.46
            - 0.48
          altitude: 1000.0
          seed: 0
```

| Field | Default | Range | Meaning |
|---|---|---|---|
| `cover` | `0.5` | `[0, 1]` | Share of the sky covered: `0` is clear, `1` is overcast. |
| `scale` | `400.0` | `> 0`, metres | Size of one cloud mass. |
| `softness` | `0.5` | `[0, 1]` | Edge softness: `0` is hard-edged, `1` is wispy. |
| `drift` | `[3.0, 1.0]` | m/s on world `x`, `z` | The wind. |
| `color` | `[0.45, 0.46, 0.48]` | linear HDR, `>= 0` (`L1263`) | Radiance of the shaded side; the sun adds to it. |
| `altitude` | `1000.0` | `> 0`, metres | World `y` of the layer. |
| `seed` | `0` | `u32` | Picks the cloud field. |

## What reads the layer

One density function of world `x`/`z`, the drift and the seed is read by every term below, so they
agree about where a cloud is.

- **The sky** draws it over the gradient and the sun disc, brighter toward the sun, and fades it out
  low over the horizon.
- **The sun on meshes, lit decals and terrain** is dimmed by the cloud found where the ray from the
  surface toward the sun meets the layer. The point is the one drawn: terrain's shadow rise lifts the
  shadow-map lookup only and does not move the cloud shadow. A sun with no shadow map is dimmed too. A
  viewmodel takes the share at the camera.
- **Light shafts** take the same share along each eye ray, so beams fall through the gaps. They need
  what shafts always need (`ludion docs atmosphere`).
- **Ambient and sky reflections** blend toward `color` as `cover` rises: overcast shade is cool and
  even.

## Rules

- **Drawing only.** The layer drifts on the game clock, so a held clock holds the clouds. Nothing of
  it enters `WorldHash`, and the simulation cannot read it.
- **`cover: 0` renders identically to no layer.**
- **The field repeats** every `256 · scale` metres.

## Gotchas

- **Sprites, particles and rain ignore the cloud shadow.** A sunlit particle inside a cloud shadow
  stays sunlit; a game that sees this is the reason to add it.
- **Reflection-probe captures omit the layer** (`ludion docs reflection-probes`).
- **A camera at or above `altitude` sees no clouds.**
- **These keep the clear-sky sun:** the GI bake and its injected sun, the composite's haze colour, and
  point and spot light scatter.
- **No sim-side query** answers how much sun reaches a point.
- **The drawn layer thins toward the horizon:** it fades out below about 9 degrees of elevation and
  is gone below 2, so the horizon is the bare gradient however high the `cover`.
- **Distant clouds in the sky are smoother than their shadows:** the sky drops detail finer than a
  pixel, so it does not shimmer, and the shafts drop detail finer than their sampling; the ground
  shadows keep the full field.

## Next

- `ludion docs environment` — the sky gradient and image-based lighting.
- `ludion docs lighting` — the sun and its shadow map.
- `ludion docs atmosphere` — fog and light shafts.
- `ludion docs terrain` — the ground the cloud shadows cross.
