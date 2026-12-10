# Plan: The painterly filter

## Why

An external game's request 0040 (owner go-ahead given) asks for a painterly look: small detail
flattened into stroke-like patches while the shapes stay legible. It is an imaging operator, so it
belongs in the post chain (`Plan/post-process-pipeline.md`) as an opt-in stage of `PostProcess`,
style-agnostic like the rest of that chain.

## Decisions

1. **Anisotropic Kuwahara with polynomial sector weights.** Edge-preserving and structure-following,
   computed from one frame, and it needs no texture. Rejected: classic Kuwahara (isotropic square
   blocks), bilateral or guided filtering (blur, not strokes), an oil-paint histogram (posterizes and
   flickers), stroke-based rendering with brush textures (needs anchoring, swims, needs an asset).
2. **Three fields: `paint`, `paint_size`, `paint_near`.** Strength and gate, filter radius as a
   fraction of the frame height, and the distance over which the stroke fades in. The sharpness
   exponent `q = 8` and the anisotropy weight `α = 1` are fixed: no knob until a look asks for one.
3. **Chain position `… vignette → paint → SMAA → grain → dither`.** The filter works on
   display-referred colour and takes its own passes by pipeline decision 2's sampling-footprint rule.
   Grain and dither stay last, owned by whichever pass is last before the overlay, so the filter
   never smears them. Rejected: filtering the scene-referred HDR (highlights would dominate the
   sector variances) and filtering after grain (it would erase it).
4. **Distance falloff, viewmodel crisp, opaque depth only.** The stroke fades in over `paint_near`
   metres so what is close stays readable; the viewmodel is never painted. Transparent layers take
   the distance of the opaque surface behind them, which is a known limitation.
5. **No temporal state and no stroke texture.** The image stays a function of world state (pipeline
   decision 5's reason for rejecting temporal AA). The risk is sub-pixel flicker in motion, measured
   by the acceptance wave's `--frames` strip.
6. **Half resolution is a `Quality` axis, `paint_scale`, mirroring `ssr_scale`.** A cheaper filter is
   the client's call, never the scene's (pipeline decision 4: content must not dictate the client's
   GPU budget). It is a fraction of the **render** extent, since the stroke radius is authored against
   the render height, bounded `0.5..=1.0`. `full`, `high` and `medium` hold `1.0` and only `low`
   spends `0.5`: a reduced-extent filter is a softer, blockier stroke, which is a look change, not a
   coarser estimate of the same picture. `Quality` has no `paint` toggle: no preset masks the stage,
   because it is the game's art direction, not an optional effect.
7. **`RenderView` and probe capture ignore `paint`** (`L2377` names it). Neither runs the stage.
8. **`paint` is its own budget group** over `paint_tensor` and `paint_filter`, so the cost reads as
   one number.
9. **Absent means byte-identical, by construction.** With no `paint` authored, no pass is built and
   no existing uniform changes; the fields skip serialization at their defaults, so `WorldHash` and
   committed replays do not move.

## Waves

- **W1, the stage.** 01a, the data path: fields, validation, editor roster, `PostData`, deferrals.
  01b, the passes: graph, shaders, recorder, budget group. Full resolution.
- **W2, half resolution:** the `paint_scale` quality axis.
- **W3, acceptance:** the docs topic, a gallery scene, its golden, a `--frames` strip and a budget.

## Deferred, with triggers

- **`paint_scale` in the typed schema.** `QualityProfile.paint_scale` is `#[schemars(skip)]`, so
  neither schema hash covers it. Trigger: the next replay re-record.
- **An edge or detail knob** (`q`, `α`). Trigger: the owner's sitting asks for looser or sharper
  edges.
- **Painted views and probe captures.** Trigger: a game authors a painted view.
- **Transparent-layer distance in the falloff.** Trigger: a look where a near transparent layer is
  visibly painted at its background's strength.

## Status

- **W2, half resolution:** `QualityParams.paint_scale` (`[params]`, the profile descriptor), and the
  reduced path `paint_down → paint_tensor → paint_filter → paint_blend`.
- **W3, acceptance:** `ludion docs post-processing` (the three fields) and `render-views` (ignored in a
  view); `examples/gallery/painterly.yaml` and its Windows golden, the unpainted frame being a `--set`
  of `paint` to `0.0`. No budget file yet: the filter's cost is to be fixed first.
- **Cost, measured before that fix:** RTX 3090, 1920x1080, release, medians of four 120-frame runs on
  the gallery scene (`paint_size 0.006`, a 6.5 px radius). At `paint_scale 1.0` the `paint` group is
  45.29 ms of a 45.85 ms GPU frame; at `0.5` it is 2.88 ms of 3.47 ms. `paint_filter` is nearly all of
  it, its taps growing with the square of the radius. The aim of the fix is a cost roughly independent
  of the radius; it re-blesses the golden and writes the budget.
- **Motion:** the camera rides `paths/painterly-dolly.path.yaml` at one centimetre a tick. Over ticks
  1–6 at 960x540 the painted frames change no more than the unpainted ones: mean absolute difference
  between neighbours 0.93–0.94 of 255 against 0.95–0.97, pixels moving more than 16 steps 1.6% against
  1.8%, second difference 1.54–1.56 against 1.61–1.63. A GPU test pins that a one-pixel pan moves the
  painted picture by one pixel.
- **Owed:** the cost fix and the RTX 3090 budget, the human look sitting (the stroke, and the filter's
  sector constants), the M4 golden and budget twin, and the `paint_scale` schema fold-in (Deferred).
