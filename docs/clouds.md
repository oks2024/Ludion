---
description: The Environment cloud layer: fields, flat and slab modes, cloud shadows, shafts, overcast, limits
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
`examples/gallery/cloud-sky.yaml` is open ground under broken cloud, with fog and shafts on, lit
tilemap walls and a stand of lit sprites; `examples/gallery/cloud-slab.yaml` is the same scene with
`mode: slab`.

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
          mode: flat
```

| Field | Default | Range | Meaning |
|---|---|---|---|
| `cover` | `0.5` | `[0, 1]` | Share of the sky covered: `0` is clear, `1` is overcast. |
| `scale` | `400.0` | `> 0`, metres | Size of one cloud mass. |
| `softness` | `0.5` | `[0, 1]` | Edge softness: `0` is hard-edged, `1` is wispy. |
| `drift` | `[3.0, 1.0]` | m/s on world `x`, `z` | The wind. |
| `offset` | `[0.0, 0.0]` | metres on world `x`, `z` | Added to `drift · t`. A game integrates it for wind that changes, wrapped to `Clouds::period_metres()` (see Weather that changes). |
| `color` | `[0.45, 0.46, 0.48]` | linear HDR, `>= 0` (`L1263`) | Radiance of an overcast's shaded side: the more the sky is covered, the more the clouds, the horizon and the ambient light take it; the sun adds to it. Under `sky: atmosphere` it is that radiance with the sun overhead and follows the sun from there (see Day and night). In `slab` mode, broken clouds are shaded by the sky's own colours instead (see Slab mode). |
| `shadow` | `1.0` | `[0, 1]` | How much the layer shades the sun, shafts and ambient; `0` leaves lighting as without clouds. |
| `altitude` | `1000.0` | `> 0`, metres | World `y` of the layer. |
| `seed` | `0` | `u32` | Picks the cloud field. |
| `mode` | `flat` | `flat`, `slab` | How the sky draws the layer; the shadows, shafts and ambient read the same field in both. Not written at `flat`. |

## Slab mode

`flat` draws a sheet at `altitude`: crisp, streaked, the cheapest. `slab` draws masses with height, lit
rims and darker undersides: a ray-marched slab one `scale` thick standing on `altitude`, so a cloud's
shadow falls from its base. Pick it when the sky is in view and its cost is affordable: about 0.3 ms
more GPU at 1080p on the pinned RTX 3090 at `full` (0.56 ms for the march and the sky draw on `cloud-slab`, against 0.24 ms for the flat layer there), growing with
the sky's share of the screen.

- **Broken cloud toward the horizon** is cut back a little so gaps stay: a ray there crosses far more
  cloud than one overhead. Cover from 0.75 up stays closed.
- **`color` and the sky.** Broken clouds are shaded by the sky's own colours, easing into `color` between
  `cover` 0.5 and 0.9, under either sky. So in `slab`, `color` does not change the clouds at `cover`
  0.5 or below: in a gradient scene darken the sky colours too (see Day and night). Under
  `sky: atmosphere` the air lights broken clouds, and the sun's scatter in a layer, flat or slab,
  reddens and sets with the sun.
- **The first slab frame** of a run builds the slab's bake pipelines and noise textures (51 MiB, kept for the
  renderer's life); a scene that never asks builds nothing. That frame takes about 8 ms longer than a steady one,
  and about 100 ms longer when the driver has not cached the shaders (a first launch, or the first after a driver
  or engine update). It is paid by whichever frame draws a slab first: the scene's first image, a switch of `mode`
  in play, a change to a first slab scene. To hide it, draw one slab frame behind a loading screen or a fade; a
  later switch then shows no hitch.
- **An orthographic camera** sees the sky along one direction, so the slab is one colour.
- **By preset** (`ludion docs quality`): the slab is marched in its own pass at half the render extent and
  composited at full resolution, so geometry edges stay sharp and nothing is carried between frames. `full` and
  `high` march 64 steps (about 0.56 ms of GPU on `cloud-slab` at 1080p on the pinned RTX 3090, 0.87 ms on a view
  filled with sky); `medium` marches 40 (0.40 and 0.61 ms) and shows faint vertical streaks on a low cloud bank
  and a little grain on small clouds' edges; `low` draws the flat layer, so a machine at `low` sees `flat`:
  check a slab scene there too.
- **On iOS** an exported app draws the flat layer unless `[ios] cloud_slab = true` (`ludion docs export`).

## What reads the layer

One density function of world `x`/`z`, the drift, `offset` and the seed is read by every term below, so they
agree about where a cloud is.

- **The sky** draws it over the gradient and the sun disc, brighter toward the sun, fades the cloud
  masses out low over the horizon and blends that band toward `color` by `cover`. Under
  `sky: atmosphere` the band and the masses each stand over the clear sky, so none of it leaks between
  them and a closed layer hides the stars and the disc; the planet's ground under the horizon is lit
  by the cloud; and the haze takes the same colour by the cover.
- **The sun on meshes, lit decals and terrain** is dimmed by the cloud found where the ray from the
  surface toward the sun meets the layer. The point is the one drawn: terrain's shadow rise lifts the
  shadow-map lookup only and does not move the cloud shadow. A sun with no shadow map is dimmed too. A
  viewmodel takes the share at the camera. `shadow` scales the dimming. A sun at or below the horizon
  is not dimmed, except under `sky: atmosphere`, where the layer also shades a sun that lights from
  just under it.
- **Lit billboards** take the same dimming on the sun. A tilemap cell takes it per pixel; a lit sprite
  once, at the midpoint of its bottom edge, so a standing sprite matches the ground under it; lit
  particles and rain once per particle, streak or splash. Unlit billboards and world text never do.
- **Light shafts** take the same share along each eye ray, so beams fall through the gaps. They need
  what shafts always need (`ludion docs atmosphere`).
- **Ambient and sky reflections** blend toward `color` by `cover · shadow`: overcast shade is cool and
  even. Only meshes and terrain take this blend; lit sprites, tilemaps and particles keep the flat
  scene ambient.

## Weather that changes

A constant wind is `drift`. A wind that changes during play is `drift: [0, 0]` and a game system that
integrates `offset`: the drawn field sits at `drift · t + offset`, so writing a new `drift` at run
time teleports it by `Δdrift · t`.

```rust
let period = clouds.period_metres();
for (offset, speed) in clouds.offset.iter_mut().zip(wind) {
    let wrapped = (*offset + speed * ctx.game_dt).rem_euclid(period);
    // A tiny negative value rounds up to `period` itself.
    *offset = if wrapped < period { wrapped } else { 0.0 };
}
```

The wrap moves no cloud and keeps the value small however long the game runs. `cover`, `color`,
`softness` and `shadow` may be eased freely. `crates/ludion/examples/cloud_weather.rs` does all of
it, turning the sky from clear to storm and back.

## Day and night

Under `sky: atmosphere` nothing is scripted. `color` is the clouds' colour with the sun overhead. From
there it follows the sun: about 0.9 of it at 45 degrees, warm and near 0.6 in red at 6, red and 0.25
at 1, then down to a night floor, your sky's horizon and zenith mixed, which comes in as the sun sets.
The horizon band, a slab's overcast, the haze, the ambient light and the reflections take that one
colour, and `low` does the same. `color` stays an absolute radiance for the scene's own sun, so a game
that changes the light's `intensity` scales it too.

In a gradient scene `color` is an absolute radiance, not a tint of the sun: left alone, the clouds
glow at night. The system that moves the `DirectionalLight` scales it with a floor for the night sky.
In `slab` mode it scales the sky colours the same way, since they shade broken clouds:

```rust
let light = (sun_intensity / NOON_INTENSITY).max(NIGHT_FLOOR);
clouds.color = DAY_COLOR.map(|channel| channel * light);
environment.sky_zenith = DAY_ZENITH.map(|channel| channel * light);
environment.sky_horizon = DAY_HORIZON.map(|channel| channel * light);
```

## Per-scene constants

Set these per scene, not per frame; the clouds jump when one changes.

- `scale` rescales the whole field about the world origin and changes its period.
- `altitude` moves every ground shadow, which is found along the ray toward the sun.
- `seed` swaps the field.

## Rules

- **Drawing only.** The layer drifts on the game clock, so a held clock holds the clouds. The drawn
  drift never enters `WorldHash` and the simulation cannot read the density. `Environment` is a
  component like any other, so a system that writes `clouds` writes hashed state.
- **`cover: 0` renders identically to no layer.**
- **`shadow: 0` lights the scene as with no layer;** the sky still draws it.
- **The field repeats** every `256 · scale` metres.

## Gotchas

- **Reflection-probe captures omit the layer** (`ludion docs reflection-probes`).
- **A camera at or above `altitude` sees no clouds.**
- **Slab limits:** geometry that reaches into the slab is not handled (clouds draw only where no
  geometry was written), and the clouds take no haze or aerial perspective.
- **These keep the clear-sky sun:** the GI bake and its injected sun, point and spot light scatter,
  and in a gradient scene the composite's haze colour.
- **No sim-side query** answers how much sun reaches a point.
- **The cloud masses thin toward the horizon:** they fade out below about 9 degrees of elevation and
  are gone below 2, and the band under them takes `color` by `cover`. In a gradient scene the ground
  below the horizon and the haze keep the gradient, so a high `cover` shows a step at the horizon
  where nothing hides it.
- **A closed slab is not fully opaque far away:** at night a few stars can show faintly about 2 degrees
  above the horizon.
- **A very low sun stripes walls:** within about a degree of the horizon, broken cloud shades a wall in
  thin horizontal bands. The ray toward the sun meets the layer very far off, so 1 m of height moves
  that point by 60 m at 1 degree and by up to 1 km at the horizon.
- **Distant clouds in the sky are smoother than their shadows:** the sky drops detail finer than a
  pixel, so it does not shimmer, and the shafts drop detail finer than their sampling; the ground
  shadows keep the full field.

## Next

- `ludion docs environment` — the sky gradient and image-based lighting.
- `ludion docs lighting` — the sun and its shadow map.
- `ludion docs atmosphere` — fog and light shafts.
- `ludion docs terrain` — the ground the cloud shadows cross.
