---
description: The SkyBody component: suns, moons and planets in the sky, phases, eclipses, moving them every tick
---

# Sky bodies

**Scope:** `SkyBody`, a disc at infinity in the sky (a moon, a planet, a second sun), on any entity.
The sky behind it, with its stars and nebula, is `ludion docs environment`; the cloud layer over it
is `ludion docs clouds`; the sun's light is `ludion docs lighting`.

## The loop

```
ludion check-scene scene.yaml
ludion render --scene examples/gallery/sky-bodies.yaml --width 1920 --height 1080 --out sky.png
cargo run -p ludion --example sky_bodies
```

## Format

From `examples/gallery/sky-bodies.yaml`: a sun on the light and a lit planet.

```yaml
      SkyBody:
        angular_size_deg: 6.0
        colors:
          - - 5.0
            - 4.0
            - 2.4
          - - 3.0
            - 1.8
            - 0.8
        follows_light: true
```

```yaml
      SkyBody:
        direction:
          - -0.321
          - 0.342
          - -0.883
        angular_size_deg: 22.0
        shading: lit
        colors:
          - - 0.85
            - 0.48
            - 0.28
          - - 0.004
            - 0.006
            - 0.012
        rim:
          color:
            - 0.25
            - 0.4
            - 0.75
          width: 0.08
```

| Field | Default | Range | Meaning |
|---|---|---|---|
| `direction` | `[0, 0.3, -1]` | non-zero, finite (`L1347`) | World-space direction toward the body, any length; no parent or prefab placement turns it. |
| `angular_size_deg` | `2.0` | `(0, 90]` (`L1014`) | The full angle the disc covers. |
| `shading` | `emissive` | `emissive`, `lit` | Glowing, or lit by the light. |
| `colors` | `[[1, 1, 1], [0.25, 0.25, 0.25]]` | linear HDR, `>= 0` (`L1263`) | `emissive`: centre and limb. `lit`: albedo and the unlit side. |
| `rim` | none | | A glow outside the edge. |
| `rim.color` | `[1, 1, 1]` | linear HDR, `>= 0` (`L1263`) | The glow at the edge. |
| `rim.width` | `0.1` | `(0, 4]` (`L1014`) | Falloff length in body radii: about a third of the glow is left one width out, and it ends at four. |
| `follows_light` | `false` | one per scene (`L1349`) | Sit on the `DirectionalLight`. |

At most 8 bodies are drawn, the lowest entity ids first (`L1348`). `Visibility` hides a body, and a
hidden body does not count towards the 8. A body narrower than a pixel fades instead of flickering.

## Draw order and eclipses

Gradient or air, then stars and nebula, then the `follows_light` body, then the other bodies from
small to large, then the authored sun disc, then clouds. So a larger body always covers a smaller
one, the follower excepted: a moon cannot cross in front of a planet that looks larger than it.

So a moon crosses the sun only when the sun is a `follows_light` body: the authored
`sun_disc_size` disc is drawn over every body. An eclipse is a picture only and **does not dim the
scene's light**; a game that wants that lowers `DirectionalLight.intensity` itself.
Bodies do not fade by day, as stars and nebula do under `sky: atmosphere`.

## `lit` and phases

A `lit` body is a sphere lit by the `DirectionalLight`, so its phase follows from the angle between
it and the light: `colors[0]` is the albedo, multiplied by the light's colour and intensity, and
`colors[1]` is the unlit side's radiance, always added. The rim takes the light's colour too and is
brightest toward it. Without a light only `colors[1]` shows and there is no rim.

A `lit` body with `follows_light: true` is always a dark disc, because its light is behind it: a
sun is `emissive`.

Where the unlit side emits nothing, a new moon by day is the sky's colour, not a black disc.

## The follower

`follows_light: true` puts the body on the scene's `DirectionalLight`; `direction` is used only
without a light. It replaces the sky's authored disc: `sun_disc_size` draws nothing (`L1350`, a
warning) and `sun_disc_intensity` is ignored. Set `DirectionalLight.angular_radius` to half the
body's `angular_size_deg` so highlights match the disc.

On the gradient sky it has its authored colours; under `sky: atmosphere` they are multiplied by the
light's colour and intensity, then by the air.

## Under the atmosphere

`sky: atmosphere` dims and reddens every body along the view, and the ground hides it. A `lit` body
is above the air, so it stays lit after sunset. Where the atmosphere is replaced by the computed
gradient (`--quality low`, iOS by default), a body takes the air at its centre, so a very wide low
body has one tint.

## Changing bodies every tick

A body has no distance: it has no parallax, and it looks the same from anywhere. A game that travels
writes `direction` and `angular_size_deg` from its own positions, in a sim system, like any other
component. A sphere of radius `r` at distance `d` (`d > r`) covers

```
angular_size_deg = 2 · asin(r / d), in degrees
```

Parallax from travel is in what the game writes. Up close, where a real surface is needed, the game
places a mesh and hides the body. `crates/ludion/examples/sky_bodies.rs` approaches a planet and
reports the tick to swap at.

## Limits

- **A picture only.** Bodies light nothing and reach neither the image-based lighting nor a
  reflection probe.
- **Under an `Environment` only.** Without one there is no sky and bodies draw nothing.
- **No layers.** `RenderLayers` does not filter a body, and a view with `sun: false` shows a `lit`
  body unlit (`ludion docs render-views`).
- **An orthographic camera sees one direction,** so a body fills the frame or is absent.
- **At most 8**, with no textures or rings.
- **Cost,** on an RTX 3090 at 1920x1080, rimmed bodies, half of them `lit`: 8 bodies of 2 degrees 0.07 ms; 8 overlapping bodies of 60
  degrees 0.11 ms, or 0.14 ms over stars and nebula.
