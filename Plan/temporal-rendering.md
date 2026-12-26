# Plan: Temporal rendering (deferred)

A record, not a design. It says what statelessness costs, what a temporal path would have to guarantee, and what
reopens the question.

## Problem

The renderer carries no history: a frame at tick N renders the same whatever was drawn before it
(`dev-docs/ludion-renderer.md`, "No temporal accumulation"). That caps the techniques whose cost or quality depends on
accumulating over frames:

- cloud reprojection;
- TAA;
- temporal upscaling;
- denoising of stochastic GI or SSR.

Earlier records bear on it, and this one overturns none of them:

- `post-process-pipeline.md` decision 5 rejects TAA: reprojection makes the image a function of the camera's history
  rather than of world state.
- `global-illumination.md` §7 separates path-independent world-space caches from screen-space history.
- `reflections.md` decision 12 holds a trigger of its own, for temporal SSR.

A velocity target now exists (motion blur, `post-process-pipeline.md`); nothing else in this record changes.

## Requirement

Results stay quick to validate (`engine-pillars.md`, Pillar 3; `dev-docs/determinism.md`).

- A single frame at a given tick stays reproducible, for goldens and for agent iteration.
- Any temporal path has a deterministic test mode.
- Its convergence is bounded, by a frame or iteration count and never by wall-clock time, and tests can check it.
- Images keep gating on SSIM, and a test that flakes on history is a P0 bug.

## Candidate approaches

None is chosen.

- **Opt-in history with a test-mode bypass:** games turn accumulation on; verification renders without it.
- **Fixed warm-up:** render N frames before every capture, so the captured frame has a defined history.
- **Reprojection limited to sky and clouds:** history only for the layer at effectively infinite or very large depth.

## Measured gap

From the cloud evaluation, [`volumetric-clouds-and-sky.md`](volumetric-clouds-and-sky.md), "The stateless cost". The
savings are estimates of what 1/16 reprojection would give back; no reprojection was built, and the M4 was not measured.
For the volume it is about 1.6 to 1.7 ms on the RTX 3090 and several ms on an M4 full tier; for the slab, about 0.5 to
0.6 ms and about 3 to 4 ms. That record also gives the stateless alternative, reduced tiers that trade resolution and
steps for cost.

## Trigger

Either of:

- A shipped feature whose stateless cost breaks a pinned budget: for example, a marched cloud mode is adopted and its
  M4 tier misses 60 fps at 1080p.
- A game that needs TAA or temporal upscaling.

## Status

**Deferred.** No temporal code exists, and none is scheduled.
