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
          offset:
            - 0.0
            - 0.0
          color:
            - 0.45
            - 0.46
            - 0.48
          shadow: 1.0
          altitude: 1000.0
          seed: 0
```

| Field | Default | Range | Meaning |
|---|---|---|---|
| `cover` | `0.5` | `[0, 1]` | Share of the sky covered: `0` is clear, `1` is overcast. |
| `scale` | `400.0` | `> 0`, metres | Size of one cloud mass. |
| `softness` | `0.5` | `[0, 1]` | Edge softness: `0` is hard-edged, `1` is wispy. |
| `drift` | `[3.0, 1.0]` | m/s on world `x`, `z` | The wind. |
| `offset` | `[0.0, 0.0]` | metres on world `x`, `z` | Added to `drift · t`. Wind that changes is `drift: [0, 0]` and a game system integrating `offset`; the field repeats every `256 · scale` metres, so the integrated value can be wrapped to that. |
| `color` | `[0.45, 0.46, 0.48]` | linear HDR, `>= 0` (`L1263`) | Radiance of the shaded side; the sun adds to it. |
| `shadow` | `1.0` | `[0, 1]` | How much the layer shades the sun, shafts and ambient; `0` leaves lighting as without clouds. |
| `altitude` | `1000.0` | `> 0`, metres | World `y` of the layer. |
| `seed` | `0` | `u32` | Picks the cloud field. |

## What reads the layer

One density function of world `x`/`z`, the drift, `offset` and the seed is read by every term below, so they
agree about where a cloud is.

- **The sky** draws it over the gradient and the sun disc, brighter toward the sun, fades the cloud
  masses out low over the horizon and blends that band toward `color` by `cover`.
- **The sun on meshes, lit decals and terrain** is dimmed by the cloud found where the ray from the
  surface toward the sun meets the layer. The point is the one drawn: terrain's shadow rise lifts the
  shadow-map lookup only and does not move the cloud shadow. A sun with no shadow map is dimmed too. A
  viewmodel takes the share at the camera. `shadow` scales the dimming.
- **Lit billboards** take the same dimming on the sun. A tilemap cell takes it per pixel; a lit sprite
  once, at the midpoint of its bottom edge, so a standing sprite matches the ground under it; lit
  particles and rain once per particle, streak or splash. Unlit billboards and world text never do.
- **Light shafts** take the same share along each eye ray, so beams fall through the gaps. They need
  what shafts always need (`ludion docs atmosphere`).
- **Ambient and sky reflections** blend toward `color` by `cover · shadow`: overcast shade is cool and
  even.

## Rules

- **Drawing only.** The layer drifts on the game clock, so a held clock holds the clouds. Nothing of
  it enters `WorldHash`, and the simulation cannot read it.
- **`cover: 0` renders identically to no layer.**
- **`shadow: 0` lights the scene as with no layer;** the sky still draws it.
- **The field repeats** every `256 · scale` metres.

## Gotchas

- **Reflection-probe captures omit the layer** (`ludion docs reflection-probes`).
- **A camera at or above `altitude` sees no clouds.**
- **These keep the clear-sky sun:** the GI bake and its injected sun, the composite's haze colour, and
  point and spot light scatter.
- **No sim-side query** answers how much sun reaches a point.
- **The cloud masses thin toward the horizon:** they fade out below about 9 degrees of elevation and
  are gone below 2, and the band under them takes `color` by `cover`. The ground below the horizon and
  the haze keep the gradient, so a high `cover` shows a step at the horizon where nothing hides it.
- **Distant clouds in the sky are smoother than their shadows:** the sky drops detail finer than a
  pixel, so it does not shimmer, and the shafts drop detail finer than their sampling; the ground
  shadows keep the full field.

## Next

- `ludion docs environment` — the sky gradient and image-based lighting.
- `ludion docs lighting` — the sun and its shadow map.
- `ludion docs atmosphere` — fog and light shafts.
- `ludion docs terrain` — the ground the cloud shadows cross.
