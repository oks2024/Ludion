---
description: The PostProcess imaging singleton: the pinned composite chain and every field with its range
---

# Post-processing

**Scope:** The opt-in `PostProcess` component — the pinned composite order and every field with its
range. The nine `fog_*`/`shafts` fields have their own topic, `ludion docs atmosphere`; sky, sun and
IBL are lighting; surface material is materials.

`PostProcess` is the *imaging* singleton, the same opt-in shape as `Environment` and
`DirectionalLight`: at most one is active (extract takes the lowest `EntityId` without a `PostProfile` and ignores
the rest, no error; a `PostProcess` beside a `PostProfile` is a named look for secondary views, `ludion docs render-views`), and **absent, the renderer is byte-identical to a pipeline with no `PostProcess` support
at all**. `Environment` describes how the world is *lit*, `PostProcess` what the post stack does to
the *image* the scene pass produced. One entity can carry both, as separate components:

```yaml
  - name: environment
    components:
      Environment:
        sky_zenith:
          - 0.015
          - 0.028
          - 0.075
      PostProcess:
        bloom_strength: 0.12
```

(from `examples/gallery/night-sky.yaml`.)

## The chain, in order

Most of the stack is branches in one `composite` pass, run in one pinned order:

```text
motion blur → chromatic aberration → depth of field → + bloom + halation + anamorphic → the medium (haze, then beams)
  → exposure × metered correction → tonemap → grade → LUT → vignette → paint → grain → dither
```

With SMAA on, the tail is `… vignette → paint → SMAA → grain → dither`: grain and dither move into the
AA's last pass, so the painterly filter never smears them. At a render scale other than 1 they run after the resample, at the output size, so a scaled
frame keeps the dither a smooth gradient needs. See `ludion docs anti-aliasing`.

The split is scene-referred against display-referred. Everything through the medium happens to the
*light*, in linear HDR, before any camera transform — a camera photographs fogged light, it does not
fog a photograph. The grade and vignette are a look and lens darkening on the *finished image*, so they
land after the tonemap. Grain is the emulsion recording that image; the dither is strictly last
because it hides the output quantization.

For bloom, depth of field and the beams the list shows only the *blend*: each is computed by its own
graph passes (as the painterly filter is), since an effect needing its own sampling footprint or resolution cannot fold into a
per-pixel branch. Ambient occlusion is not imaging at all but a modulation of *lighting* inside the
scene pass, so it is absent from the order entirely.

## Fields

Every field is optional with a behavior-preserving default, so an empty `PostProcess: {}` renders
exactly as no component at all. A step left at its neutral value is **skipped, not computed**: a
scene pays only for what it authors. Two shipped defaults are deliberately *not* neutral — `exposure`
is `1.3` and the dither is on — because both are the engine's imaging chain rather than an authored
effect.

This is the orientation map; `PostProcess`'s rustdoc in `crates/ludion-components/src/lib.rs` is
the reference and records why each default is its number.

**Bloom, exposure, output**

- **`bloom_threshold`** — the bright-pass luminance cutoff: pixels brighter than this bloom, `>= 0`
  (default `1.0`). Lower it to bloom more of the frame, raise it to restrict bloom to the genuinely
  overdriven highlights (see `ludion docs materials --section "Emissive + bloom (copyable)"`).
- **`bloom_strength`** — how strongly the blurred bloom is mixed back in, `>= 0` (default `0.1`).
  The default is small because the chain is a six-level pyramid compositing the sum of all six
  levels — about 5.9× the energy of a single narrow blur at the same strength; a value authored
  against a single-blur bloom blows the frame out. The mesh pass clamps its shaded radiance
  (sprites, particles and text do not) at 60 000 (below half-float overflow), and the bloom chain
  reads an infinite or NaN texel as 0 or that ceiling, so one bad texel cannot darken or poison the
  glow around it.
- **`exposure`** — a **linear multiplier** (not EV stops) on scene + bloom, applied immediately
  before the tonemap, `>= 0` (default `1.3`). It is the one scalar here that is not neutral at its
  natural value: `1.3` is what puts mid-grey where AgX expects it. Because it lands after the
  bright-pass, `bloom_threshold` keeps meaning *scene* luminance whatever the exposure is.
- **`exposure_compensation`** — a photographic offset in **EV stops**, `[-8, 8]` (default `0.0`), in
  both modes: `exposure` is multiplied by `2^exposure_compensation`, and at `0` it is left untouched.
- **`tonemap`** — `agx` (default) | `aces` | `neutral` | `none`. AgX is deliberately muted and
  expects a grade on top; `none` is the diagnostic setting, showing what the scene pass actually
  produced.
- **`dither`** — ordered sub-LSB dither on the 8-bit output (default `true`). On by default because
  banding is a defect rather than a look; it is deterministic and carries no frame index, so a
  single-frame render reproduces exactly.

**Metered exposure** — the frame sets its own exposure, the same frame, with no history.

- **`exposure_mode`** — `manual` (default) | `metered`. Metered adds one compute pass,
  `exposure_meter`, before the composite: it bins the log2 luminance of the HDR scene on a fixed
  128x72 sample grid, trims `metering_clip`, takes the mean, and multiplies `exposure` by the gain
  that puts that mean on 0.18 mid-grey, clamped to `exposure_range`. It costs the `exposure` budget
  group (`[post_groups] exposure`); `manual` schedules nothing.
- **`metering`** — `center` (default) | `average`. Pixels weigh 4 (integer weights); sky (depth at the
  far plane) weighs 1 and viewmodel pixels 0. `center` multiplies by 4 down to 1 across four rings
  from the middle to the corners. UI is drawn after the meter and never counts.
- **`metering_clip`** — `[low, high]` (default `[0.02, 0.02]`): the shares of the weight trimmed off
  the dark and bright ends before the mean, so one lamp or a black bar does not steer the frame.
  Each in `[0, 1)`, the pair summing below 1.
- **`exposure_range`** — `[min, max]` EV (default `[-2, 2]`): the correction's limits, each within
  `[-8, 8]`, `min <= max`. `[0, 0]` makes metered identical to manual.
- There is **no adaptation**: the value is a function of this frame alone, so a cut shows the new
  exposure at once. To ease between exposures, write `exposure_compensation` from a presentation
  system each tick. The `irradiance` debug view replaces the composite and stays unmetered. The
  histogram is integer atomics and one thread reduces in a fixed order, so a machine renders the same
  bytes every run. Out-of-range clip or range is `L1760`.
- **Reading the exposure.** `ludion render` prints what the meter chose, so the EV is text:
  `(metered: +1.42 EV, mean log2 -4.05)`, with `, clamped` when the correction sits on an
  `exposure_range` end (the scene wanted more); a `--frames` strip prints
  `(metered EV per frame: 0:+1.42 30:+0.88 …)`. `--debug-view exposure_meter` (or `render.debug {"view": "exposure_meter"}`) draws the metered
  frame dimmed with the 64-bin histogram over its bottom quarter: bars white inside the trimmed
  window and grey where `metering_clip` cut them, a green line at the trimmed mean, a yellow one at
  the 0.18 target, and a blue band over the means the correction does not clamp. On a `manual`
  scene the view draws the normal frame and the summary says why.

```yaml
PostProcess:
  exposure_mode: metered
  metering: center
  exposure_range:
    - -3.0
    - 2.0
  exposure_compensation: -0.5
```

**The grade** — display-referred, applied after the tonemap. Grading has no canonical order, so this one is part of the contract: white balance, then lift/gamma/gain, then contrast,
then saturation. Each step is skipped by its own comparison, so an all-identity grade is
byte-identical to no grade.

**The LUT** (step 7a) runs right after the grade and before the vignette, grain and dither. It is
display-referred too, and its position is the point: it recolours the image the grade finished, and
never the silhouette, vignette or grain drawn after it.

- **`lut`** — `{ path, strength }` (default none — off, and the gate: the pixels and the frame graph are
  byte-identical to a scene without it). `path` is a `.cube` 3D table under the content root, size
  17, 33 or 65, red varying fastest, with optional `DOMAIN_MIN`/`DOMAIN_MAX` or Resolve's
  `LUT_3D_INPUT_RANGE lo hi`; header keywords come before the first data row. `strength` (`[0, 1]`,
  default `1.0`) mixes the graded colour in. The table is indexed by the **sRGB-encoded** colour, the
  space a LUT authored in Resolve or Photoshop on an exported frame describes, and sampled trilinearly.
  A missing file is `L1101`, a malformed one `L2390`, a 1D table or another size `L2391`; `ludion
  check-scene` reports all three at `/entities/<i>/components/PostProcess/lut/path`.
  `PostProcess: { lut: { path: luts/warm.cube, strength: 0.8 } }`.

  **Authoring a LUT** — `ludion lut` (each verb takes `--json`): `identity --size N --out x.cube` writes
  a neutral table to grade in Resolve or Photoshop (indexed in sRGB, as above); `bake --scene s.yaml
  --out x.cube` bakes the scene's analytic grade (white balance, lift/gamma/gain, contrast, saturation);
  `apply --lut x.cube --image in.png --out out.png [--strength S]` runs the in-engine operation on a
  still; `stats x.cube` prints the hue, saturation and lightness shift of six colour bands. The LUT
  runs **after** the analytic grade, so to reproduce a baked grade reset those fields to identity and
  point `lut` at the bake, or the grade lands twice.

- **`temperature`** / **`tint`** — white balance, blue↔amber and green↔magenta, both `[-1, 1]`
  (default `0.0`), applied as one luminance-preserving channel scale.
- **`lift`** / **`gamma`** / **`gain`** — the ASC CDL triples, `pow(max(x * gain + lift, 0), 1 /
  gamma)` (defaults `[0,0,0]` / `[1,1,1]` / `[1,1,1]`). `gamma` is applied as its **reciprocal**, so
  a higher value *brightens* the midtones — the convention every grading UI uses.
- **`contrast`** — about a `0.5` pivot, `>= 0` (default `1.0`). On a mostly-dark frame it cannot
  deepen the shadows without pushing them through zero; darken with `gamma` instead.
- **`saturation`** — a mix toward Rec.709 luma, `>= 0` (default `1.0`); past `1.0` extrapolates.

**The medium** — `fog_density`, `fog_color`, `fog_start`, `fog_height`, `fog_height_falloff`,
`fog_albedo`, `fog_sky`, `fog_anisotropy` and `shafts` are nine knobs on one participating medium,
not on two effects. `ludion docs atmosphere` is the model; defaults are `0.0` extinction (which gates
the whole thing off), a mid grey ambient radiance, `1.0` albedo, `0.0` sky coupling and `0.7`
anisotropy.

**Ambient occlusion**

- **`ssao`** — how much of the estimate to apply, `[0, 1]` (default `0.0` — off, and the gate). Above
  zero, three passes are prepended to the frame; at zero none is built. SSAO, SSR and DoF skip a
  first-person viewmodel's pixels: `ludion docs viewmodel`.
- **`ssao_radius`** — the sampling hemisphere in **world units**, `>= 0` (default `0.5`), which is
  what makes the effect identical at any resolution and any render scale.
- **`ssao_bias`** — the world-space depth a sample must clear before it counts as occluded, `>= 0`
  (default `0.02`). Raise it if flat walls look dirty; lower it if contact shadows pull away.
- **`ssao_direct`** — how much of the finished factor *also* attenuates direct light, `[0, 1]`
  (default `0.0` — the ambient + IBL term only). The default split keeps AO from reading as dirt on
  torch highlights; this field covers a scene lit almost entirely by direct light, whose ambient
  term has nothing for AO to remove. Emissive is untouched at any setting.

**The lens**

- **`dof`** — the far field's circle of confusion as a fraction of the frame's height, `[0, 0.25]`
  (default `0.0` — off, and the gate). It is the lens's *aperture*: there is deliberately no separate
  in-focus range, since the sharp band follows from the aperture. Widen it by lowering `dof`.
- **`focus_distance`** — the focal plane in world units, `>= 0` (default `10.0`; inert while `dof` is
  zero). A game that wants autofocus writes this field from a system each tick: a sim system (hashed, replays) or a presentation
  system on a presentation entity's `PostProcess` (unhashed, `ludion docs presentation`; the scene must
  have no sim `PostProcess`, which would win). Either way it is a function of world state, never of the
  camera's history, which an engine-side autofocus would make the image.
  `ludion render --look-at` sets it to the framing distance. A sprite, particle or world text uses its
  own distance for the circle of confusion, so focusing on a character sprite keeps it sharp.
- **`vignette`** / **`vignette_radius`** — corner darkening strength `[0, 1]` (default `0.0` — off,
  and the gate) and the normalized screen radius it starts at `[0, 1]` (default `0.5`). The geometry
  is a function of normalized screen position alone, so it is elliptical and resolution-independent.
- **`chromatic_aberration`** — radial per-channel displacement at an edge midpoint, in normalized
  screen units, `[0, 0.1]` (default `0.0`). Applied at the fetch: it is how the image was formed, not
  something done to it.
- **`halation`** — a warm bleed around bright sources, `>= 0` (default `0.0`). It reuses the bloom
  chain's blurred bright field rather than blurring again, so it inherits `bloom_threshold`, the
  chain's radius and its gain — and a useful value therefore sits near `bloom_strength`'s own `0.1`.
  The default hue is the film stock's red-orange; **`halation_color`** (linear RGB, each element
  `>= 0`, not all zero; default none) replaces it, e.g. `[1.0, 0.25, 0.08]` for a sodium-amber glow.
  The colour is normalized by its Rec.709 luma, so it changes the hue and never the amount.
- **`anamorphic`** — horizontal lens streaks off the bright sources, `[0, 1]` (default `0.0` — off,
  and the gate: the ten-pass `lens` chain is not in the graph at zero). A hard horizontal line
  through each source above `bloom_threshold`, added with the bloom mix; nothing leaks up or down.
  **`anamorphic_length`** (`[0, 1]`, default `0.35`) is how far it reaches: at the default and
  `anamorphic: 0.5` the visible half-length of a small bright source is about 0.3 of the frame's
  width. **`anamorphic_tint`** (linear RGB, default `[0.55, 0.7, 1.0]`, luma-normalized like
  `halation_color`) is its colour. **`anamorphic_threshold`** (`>= 0`, default none) is an extra
  cutoff on top of `bloom_threshold`, so only the brightest sources streak. It costs the `lens`
  budget group (`[post_groups] lens`). `--set` example:
  `ludion render --scene s.yaml --set /entities/0/components/PostProcess/anamorphic=0.1 --out s.png`.
- **`grain`** / **`grain_size`** — monochrome additive grain in the **sRGB-encoded** domain, `[0, 1]`
  (default `0.0` — off, and the gate), with a cell side as a fraction of the frame's height `[0, 1]`
  (default `0.002`, about two output pixels at 1080p; the cell is the same fraction of the frame at
  any render scale). The pattern is a deterministic integer hash. **`grain_motion`** is `static`
  (default, and skipped when serialized) or `animated`: static carries no frame index, so a moving
  camera moves through a fixed field; animated folds the game tick (`GameClock` time, as the rain and
  particles read it) into the hash, so the field re-rolls once per tick, holds while the clock is held,
  and reproduces across processes. A single-frame `ludion render` is tick 0; `--frames 0,1,2` shows the
  motion. Inert while `grain` is `0`.
- **`ssr`** — screen-space reflections, `[0, 1]` (default `0.0` — off, and the gate): the strength
  that scales the trace's confidence, so `0.0` is exactly the sky reflection. It is opt-in per
  scene. **`ssr_fade`** is the roughness band `[start, end]` (default `[0.45, 0.65]`) over which the
  trace gives way to the sky; **`ssr_max_distance`** (default `30`) and **`ssr_thickness`**
  (default `0.5`) are world units, both `> 0`. A miss falls back to the sky, and a machine's
  quality can switch it off (`ludion docs quality`).
  `examples/gallery/mirror-floor.yaml` is the worked scene; `ludion render --debug-view ssr_confidence`
  (or `ssr_footprint`) shows what the trace found.

**The painterly filter** — small detail flattened into stroke-like patches that follow the picture's
edges, while strong outlines stay. It reads only the current frame (no history, no brush texture), so
the strokes move with the content and a frame reproduces. It costs the `paint` budget group
(`[post_groups] paint`). The filter reads a fixed number of taps per pixel, so its cost does not grow
with `paint_size`.

- **`paint`** — strength, `[0, 1]` (default `0.0` — off, and the gate: no pass is built). `1.0` shows
  the filtered picture; between, it mixes with the unfiltered one.
- **`paint_size`** — the filter radius as a fraction of the frame's height, `[0, 0.008]` (default
  `0.003`: about 3 px, a 6 px stroke at 1080p). Larger gives broader, flatter patches and swallows
  thinner detail. The radius is never under one pixel at the filter's extent; `0.0` is the finest.
- **`paint_near`** — metres from the camera over which the stroke fades in, `>= 0` (default `0.0`:
  even at every distance). What is close stays readable while the distance turns painterly.

A first-person viewmodel is never painted. The fade reads opaque depth, so a transparent layer takes
the distance of the surface behind it. A `RenderView` and a probe capture ignore `paint` (`L2377`).
A machine can run the filter at reduced extent, which is the quality axis `paint_scale`
(`ludion docs quality`), not a scene field.

`examples/gallery/painterly.yaml` is the worked scene; the same frame without the filter is
`ludion render --scene examples/gallery/painterly.yaml --set /entities/1/components/PostProcess/paint=0.0 --out off.png`.

Motion blur is one struct field, `motion_blur { shutter, max_streak, samples }`, off by default:
`ludion docs motion-blur`.

## Rules

Every scalar rides its schema range, so an out-of-range value is an `L1014` naming the field with a
JSON Pointer at it, and a misspelled `tonemap` is the same code listing the four allowed values. A
non-finite value cannot be authored at all — the scene format has no spelling for `.nan`/`.inf`, and
neither does JSON on the wire. The three **triples** are what a schema range cannot reach (it does not
apply to array elements), so `gain >= 0`, `gamma > 0` and `fog_color >= 0` are checked semantically
and report `L1130` at the offending element. `lift` is deliberately unbounded there: it is an offset,
and a negative one legitimately crushes blacks. The SSR look is `L1273` when an `ssr_fade` end is
outside `[0, 1]`, its start is not below its end, or `ssr_max_distance`/`ssr_thickness` is `0`. The
metering setup is `L1760` when a `metering_clip` end is outside `[0, 1)` or the two sum to 1 or more,
or an `exposure_range` end is outside `[-8, 8]` or its min is above its max.

Tune any of these off a contact sheet rather than by reasoning about them — `render --sweep` creates a
field the scene left unauthored, so nothing has to be added to the file first. The worked commands are
in `ludion docs atmosphere --section "The tuning loop"`; `examples/gallery/post-full.yaml` authors the
whole roster and records, in its header, the sweep or the measurement behind every number in it.

## Next

- `ludion docs motion-blur` — per-pixel blur of what moved over one tick.
- `ludion docs atmosphere` — fog and light shafts as one participating medium.
- `ludion docs lighting` — the sun and its shadow map.
- `ludion docs environment` — the sky and image-based lighting.
- `ludion docs reflection-probes` — the captured reflections `ssr` blends over.
- `ludion docs materials` — the three material scalars.
- `ludion docs verify-loop` — the golden-image gate any change here moves.
