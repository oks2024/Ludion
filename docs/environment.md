---
description: The Environment sky and image-based lighting, plus the per-instance Fade occlusion dither
---

# Environment & sky

**Scope:** The opt-in `Environment` singleton — a procedural sky (gradient or atmosphere), an optional sun/moon disc,
the flat ambient term and image-based lighting — and the independent per-instance `Fade` occlusion
dither. The sun that lights the scene is `ludion docs lighting`; imaging is
`ludion docs post-processing`; the surfaces being lit are `ludion docs materials`.

`Environment` is the `DirectionalLight` sun precedent applied to the sky and its lighting. It is
*lighting* only — what the post stack does to the finished image is `PostProcess`'s job. As with
`DirectionalLight`, at most one is ever active: extract picks the lowest `EntityId` and ignores the
rest, no error. **Absent, the renderer is byte-identical to a pipeline with no `Environment` support
at all** — the hardcoded flat ambient, the plain clear-color background, no image-based lighting.
Adding one is a content decision that re-blesses its own scene's golden and touches no other scene's
bytes.

```yaml
  - name: environment
    components:
      Environment:
        sky_zenith:
          - 0.015
          - 0.028
          - 0.075
        sky_horizon:
          - 0.07
          - 0.10
          - 0.17
        sky_ground:
          - 0.008
          - 0.010
          - 0.018
        sun_disc_size: 5.0
        sun_disc_intensity: 8.0
        ibl_intensity: 1.9
  - name: moon
    components:
      Transform:
        translation:
          - -7.0
          - 12.0
          - 9.0
      DirectionalLight:
        direction:
          - 0.36
          - -0.28
          - 0.89
        color:
          - 0.55
          - 0.65
          - 0.9
        intensity: 1.4
```

(from `examples/gallery/night-sky.yaml` — the same roughness×metallic sweep as `material-park.yaml`,
under this sky: the metals reflect the gradient instead of going flat-black, see
`ludion docs materials --section "Metals under ambient-only light"`.)

## Fields

Every field is optional with a behavior-preserving default, so authoring only a sky changes nothing
else:

- **`sky`** — `gradient` (default) or `atmosphere`: what the sky is drawn from. The atmosphere is Earth's
  air lit by the scene's `DirectionalLight`; without one the gradient is drawn. Under it the three
  colors below are the night sky's floor:
  [Sky authoring](#sky-authoring-a-gradient-or-the-atmosphere).
- **`sky_zenith` / `sky_horizon` / `sky_ground`** — linear RGB, HDR-capable (may exceed `1.0`); the
  gradient's color straight up, at the horizon, and straight down (the "ground" hemisphere under the
  horizon). Defaults are already a plausible night sky: a dim night blue (`[0.02, 0.03, 0.06]`), a
  slightly brighter dusk horizon (`[0.05, 0.06, 0.10]`), near-black underneath (`[0.01, 0.01, 0.02]`).
  Negative or non-finite components are `L1128`.
- **`sun_disc_size`** — angular diameter of a sun/moon disc drawn in the sky, in **degrees** (default
  `0.0` = no disc). The disc's *direction* is not authored here — it is read from the scene's
  `DirectionalLight` at render time, so it sits exactly where the sun/moon light comes from. A size
  authored with no `DirectionalLight` in the scene simply draws no disc. Set it to
  `2 × DirectionalLight.angular_radius` so the disc and the sun's specular highlight match (the same angle also softens the sun's shadow).
  A `SkyBody` with `follows_light` replaces this disc (`ludion docs sky-bodies`).
  An orthographic camera sees the sky along one direction, so the gradient is a single colour and a disc fills the
  frame or none of it.
- **`sun_disc_intensity`** — the disc's brightness, linear HDR, `>= 0` (default `1.0`); only relevant
  once `sun_disc_size > 0`.
- **`ambient`** — a flat ambient floor added to every lit surface (`ambient × diffuse` on meshes,
  `ambient` on lit sprites and tilemaps), linear RGB (default `[0, 0, 0]`). Under an `Environment`
  the sky's IBL *is* the ambient, so the default adds nothing; author this only for an extra floor
  beneath it. It is not scaled by `ibl_intensity`. It supersedes the engine's flat ambient
  (`[0.05, 0.05, 0.06]`, used when a scene has no `Environment`) the moment an `Environment` is
  present, so a lit sprite under an `Environment` with no sun or lights reads black unless you author it.
- **`ibl_intensity`** — an overall multiplier on the prefiltered sky's contribution to every lit
  surface, `>= 0` (default `1.0`).
- **`clouds`** — one procedural cloud layer with its shadows (default none): `ludion docs clouds`.
- **`stars`** / **`nebula`** — procedural far-field layers of the sky (default none):
  [Stars and nebula](#stars-and-nebula).

## Sky authoring: a gradient, or the atmosphere

By default you author three colors, the same discipline as palette authoring elsewhere in the engine:
they say exactly what the sky looks like. The gradient is night-capable by construction — a
torch-and-moon-lit night district is the intended case, and the defaults are already a plausible night
sky — so a daytime scene is the same three fields with brighter, warmer colors and a bigger, brighter
disc. The sky is never an image (an HDRI was considered and rejected as a binary asset smuggled in
through the back door).

`sky: atmosphere` draws a physical model of Earth's air instead, lit by the sun's direction, color and
intensity: blue at noon, red at sunset, the sun setting behind the horizon. There are no air settings
to author. As the sun passes below the horizon the three colors come in under the darkening air, and
from about 6 degrees below they are the night sky. A secondary view without the sun draws the gradient.

Ambient light and reflections come from that drawn sky, baked for the exact sun, so the three colors
light the scene at night only. A still sun costs nothing per frame. A moving one re-bakes on every
frame it moves, about 0.64 ms of GPU time on an RTX 3090 (the M4 is not measured).

The sky is drawn from a small table of the air's light, which holds the rays above and under the
horizon; only the sun's disc is computed for each pixel. Drawing a sky that fills 1080p takes about
0.034 ms of GPU time on an RTX 3090, against 0.024 ms for the gradient. The table is refilled when
the sun's height or the camera's altitude changes, with or without fog, at about 0.017 ms (the M4 is
not measured).

The `PostProcess.fog_sky` share of the haze follows the atmosphere: it is the drawn sky along the view
ray at this frame's sun, so distant geometry meets the horizon at noon, sunset and dusk, and takes the
three colors at night. Use `fog_sky: 1`: `fog_color` stays as authored at every sun height. The haze
reads the same table as the drawn sky, and reading it adds about 0.014 ms at 1080p (the M4 is not
measured).

The `DirectionalLight`'s `color * intensity` is then the sun above the air. What reaches the scene is
that times the air's transmittance at ground level: near white at noon, orange when low, and none once
the sun is below the horizon. Direct sunlight goes out over about half a degree around the horizon,
so a very fast day cycle shows it as a quick fade.

A machine whose quality turns the atmosphere off (the `low` preset, or `atmosphere = false` under
`[effects]`; `ludion docs quality`) draws the same scene as a gradient whose three colors follow this
frame's sun: computed from the same air, plus your three colors as the night comes in. The sky, the
ambient light, the reflections, the haze and the clouds all read them. Direct sunlight stays what the
air leaves of it, the disc takes that color and sets at the horizon, and stars and nebula are cut
there but not dimmed. Three colors have no heading, so this sky has no glow around the sun and no
thin orange band on the horizon: at noon it is close, at a low sun it reads flat and muted (at 6
degrees an olive gray where the atmosphere is gold), and under the horizon it stays bright where the
atmosphere shows the planet's ground. It builds no atmosphere table and runs no sky bake. The first
such frame computes the CPU's tables, about 22 ms on a Ryzen 9 5950X; a moving sun then costs about
0.05 ms of CPU a frame for the colors. On an RTX 3090 a moving sun's ambient bake takes about
0.16 ms of GPU time instead of 0.43 at the reflection cube size `low` uses (128), and under a still
sun the two cost about the same. A frame limited by its CPU shows no difference. The M4 is not
measured. A `gradient` scene is unaffected. An exported iOS app draws this gradient unless `[ios] atmosphere = true`
(`ludion docs export`).

Under either quality the clouds, the haze under them, the stars and the nebula follow the sun
(`ludion docs clouds`). A scene with any of those layers computes the CPU's tables once, about 22 ms
on a Ryzen 9 5950X, then about 0.05 ms of CPU a frame while the sun moves; a clear sky computes none.

Today's limits under the atmosphere:

- The `light_exposure` query answers with the sun as authored, not as the air leaves it.
- A reflection probe's captured sunlight follows the sun's colour and strength, but keeps the
  direction and shadows it was captured with (`ludion docs reflection-probes`).

Mechanically, the gradient eases from the horizon color toward the zenith above the horizon and
toward the ground color under it, and it is drawn as a fullscreen triangle at the far depth plane
**inside the existing scene pass** — after opaque meshes, before sprites, so alpha-blended sprites
composite over the sky rather than a flat clear color — filling only the pixels no opaque mesh wrote.
An `Environment`-less scene keeps the plain clear-color background, and the frame graph's pass list is
unaffected either way (`ludion devdocs ludion-renderer` has the graph detail).

## Image-based lighting: what the sky feeds

The sky is GPU-prefiltered — a gradient at load and again on every live edit that changes a sky
color, the atmosphere for every new sun — into the inputs a lit mesh samples for its ambient term: a diffuse irradiance map and a
roughness-mipped specular map, both combined through the split-sum approximation, plus an
environment-independent BRDF lookup table. This is what fixes the flat-black metal case
(`ludion docs materials --section "Metals under ambient-only light"`): a mirror-metal reflects the sky
instead of nothing. `ibl_intensity` scales the whole result, and **no `Environment` means no IBL** —
the mesh shader takes the flat-ambient branch instead, byte for byte. `ludion devdocs renderer-ibl`
pins the exact math (texture sizes, sample counts, the mean-radiance convention, the cache key) for
anyone touching the shader side.

The sun/moon disc is drawn in the sky background only — it is **excluded from the prefilter**. Baking
it into the IBL inputs too would double-count it: once through the analytic `DirectionalLight`'s own
specular highlight (with its shadow), and again through the reflected sky. Keeping the disc
background-only avoids that entirely, at the cost of the disc itself never appearing in a mirror
reflection — accepted scope, not a bug.

An opt-in `GiVolume` attenuates this IBL term (and the flat ambient fallback) further, per world
position: a baked sky-visibility volume that dims an interior's fill without dimming an open-sky
surface. Its own fields, calibration, and dump instruments are `ludion docs global-illumination`.

## Occlusion fade: dither, top-fade, cutaway

A rig camera's occluders come from `camera_occluders` (`ludion docs camera`).

`Fade` is a second, independent opt-in component — render-only, per-instance, and orthogonal to
`Environment` (a scene can carry either, both, or neither). It drives a deterministic screen-door
discard (a 4×4 Bayer dither) on the opaque mesh pipeline: no blend state change, no depth-write
change — some fragments of the instance simply aren't written.

```yaml
      Fade:
        fade: 0.35        # [0, 1]; 1.0 (the default) can never discard anything
        height_min: 3.0   # only fragments strictly ABOVE this world Y fade; omit to fade everywhere
```

- **`fade`** (default `1.0`) — the visibility knob. `1.0` can never discard a fragment (the Bayer
  matrix's highest threshold is `15/16`, and the rule is "discard when `fade <= threshold`"); `0.0`
  discards nearly every fragment.
- **`height_min`** (default `-f32::MAX`, i.e. every fragment is eligible) — a world-space Y cutoff:
  only fragments strictly *above* it fade, so a building's ground floor can stay solid while its
  upper stories dither away.

A mesh with no `Fade` of its own takes its nearest ancestor's through `Parent`, so fading a prefab's
root fades its parts.

`Fade` is **beauty-only**: shadows (sun, cascades, local atlas, drop-shadow occlusion) and point/spot
lights ignore it, so a faded wall still casts a full shadow and a faded lamp still lights. To hide an
entity from every pass, use `Visibility` (`ludion docs components`; `ludion docs presentation`).

`Fade` is deliberately **not** the `Mesh.color` alpha channel — that field stays a tint (unblended on
the opaque path) and `Fade` rides its own instance lane, so tinting and occlusion fade never fight
over one number. The engine never decides *who* fades or *when* — that is entirely game policy. The
three shapes a game reaches for are all just different `(fade, height_min)` pairs a system writes:

| Pattern | `fade` | `height_min` |
|---|---|---|
| Dither the whole building | `< 1` (e.g. `0.35`) | unset (`-f32::MAX`) |
| Top-fade the upper stories | small (e.g. `0.15`) | a story height (e.g. `3.0`) |
| Cutaway (near-total discard) | `≈ 0` (e.g. `0.04`) | unset (`-f32::MAX`) |

The copyable pattern — an `Occluder` marker naming its mode and one system that judges whether a wall
sits between the camera and the thing the player must see, then writes the matching `Fade` — is the
complete, runnable `crates/ludion/examples/occlusion_fade.rs` (`cargo run -p ludion --example
occlusion_fade`). A real game's occlusion *test* (which walls, with what hysteresis) is expected to be
a `ludion_spatial` raycast from the camera to the player; the `Fade` values it writes are exactly the
table above.

## Stars and nebula

Two seeded layers the sky draws from the view direction alone:

```yaml
      Environment:
        stars:  { seed: 7, density: 0.6, brightness: 4.0, tint_variation: 0.5 }
        nebula: { seed: 3, colors: [[0.10, 0.02, 0.16], [0.02, 0.08, 0.14]], coverage: 0.4, scale: 50.0 }
```

| Field | Default | Meaning |
|---|---|---|
| `stars.seed` | `0` | picks the field |
| `stars.density` | `0.5` | `[0, 1]`, how many stars; `0` draws none |
| `stars.brightness` | `1.0` | `>= 0`, linear HDR peak of the brightest star; most are far fainter |
| `stars.tint_variation` | `0.5` | `[0, 1]`: `0` all white, `1` the full warm-to-cool ramp |
| `nebula.seed` | `0` | picks the field |
| `nebula.colors` | `[[0.10, 0.02, 0.16], [0.02, 0.08, 0.14]]` | two linear HDR colours it blends between; a negative component is `L1263` |
| `nebula.coverage` | `0.4` | `[0, 1]`, how much of the sky; `0` draws none |
| `nebula.scale` | `60.0` | `[1, 180]` degrees, the angular size of the largest structures |

- **Draw order:** gradient, then stars and nebula, then sky bodies (`ludion docs sky-bodies`), then
  the sun/moon disc, then clouds. Both layers add light; bodies, the disc and the clouds hide them.
- **They light nothing.** Neither reaches the IBL or a reflection probe.
- **They hold still as the camera turns or moves**, being functions of direction only. A star is a
  soft spot about two pixels across at half brightness, at any resolution, and a view too wide or
  too coarse to separate stars sees their smooth glow instead.
- **An orthographic camera sees one direction**, so the whole background takes one flat nebula
  colour and practically never a star.
- **Under `sky: atmosphere` the air lies in front of them.** It dims and reddens both along each
  view direction, and they stop at the horizon. The computed gradient of a machine without the
  atmosphere only cuts them at the horizon.
- **Day fade.** Under `sky: atmosphere` they fade out by themselves as the sky brightens: with a sun
  of intensity 2.5 and `brightness` 4, stars are gone from about 0 degrees up, half there at -3 and
  whole at -5, and a faint nebula follows a few degrees later. A dimmer sun fades them less. In a
  gradient scene the game lowers `brightness` and the nebula's colours itself.

## What's not here

- **No texture maps or HDRI.** The sky is the authored colors or the atmosphere, with the procedural layers; an image-based sky
  stays behind the textured-PBR trigger (`Plan/phase-11-pbr.md`).
- **No time of day.** No clock drives the sun, and no turbidity or latitude settings: a game moves the
  `DirectionalLight` itself.
- **No occlusion policy.** `Fade` is plumbing; deciding which entities fade, when, and with what
  hysteresis is the game's job — the engine only guarantees the dither is deterministic once you write
  the numbers.
- **Sprites, billboards, and world-space text stay flat-ambient**, untouched by IBL. That is what
  exists today, not a style rule: a game that needs lit sprites to take the sky's light is the reason
  to add it.

## Next

- `ludion docs lighting` — the sun and its shadow map.
- `ludion docs materials` — the three material scalars.
- `ludion docs atmosphere` — fog and light shafts as one participating medium.
- `ludion docs post-processing` — the imaging chain.
- `ludion docs reflection-probes` — captured reflections that replace the sky inside a volume.
