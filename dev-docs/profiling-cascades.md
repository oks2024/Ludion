---
description: The whole frame's cascade split: per-tile GPU and record times, caster counts, the crowd_extras arms
---

# profiling-cascades

**Scope:** the cascade columns of `profile_whole_frame` and the `crowd_extras` bench arms that read
them. The whole frame itself, its composites and its span timing are `ludion devdocs profiling`.

## The split

`WholeFrameTiming::SpanAndCascades` is `Span` (every second measured frame writes pass timestamps)
plus `Renderer::set_split_sun_cascades` on every second timed frame (`(position + warmup) % 4 == 3`):
the sun's cascaded shadow pass records each cascade tile as its own render pass with its own
timestamps, reported as `shadow/cascade_N`, and `shadow` then holds their hull. The pixels are the
same but the command stream is not: one extra depth pass per tile, a store and a load on a tile
GPU. So the split perturbs what it measures, and the overhead is read rather than assumed: compare
`shadow` on span-only frames (`pass_gpu_ms("shadow", false)`) with the split hull
(`pass_gpu_ms("shadow", true)`). Split frames are timed frames, so they never feed the composites.
On split frames the atlas clear is its own untimed pass before the tiles, and every tile loads it,
so no tile's time carries the clear; the hull leaves it out too. The unsplit `shadow` still
includes the clear, so hull − unsplit understates the split's own overhead by the clear's time.
An anchored single-box sun records no tiles; its arms run `Span` and still report `shadow`.

## The columns

On `WholeFrameProfile`, outside the typed schema like the rest of it:

- `cascade_split` marks the frames that split, a subset of `timed`; a scheduled frame the timing
  ring skipped did not split.
- `render_pass_names` / `render_pass_gpu_ms`: every timed frame's per-pass GPU time, `None` where
  a frame was untimed, lost its sample or had no such pass. Rows are not additive: the `shadow`
  row of a split frame is the hull of its tiles.
- `render_sub_pass_names` / `render_sub_pass_ms`: each tile's CPU record time on split frames,
  part of `render_encode_ms`.
- `cull_views`: per cull view (`camera`, `cascade_N`, ...), the median tested, drawn and
  skinned-drawn instances over 8 frames run after the measured window with the cull's counts
  armed, so arming never touches a measured frame; those frames tick the sim, so the engine ends
  8 ticks later. Rigid = drawn − skinned; a bucket holding any skinned instance counts as skinned.

Casters split into skinned and rigid by count only, never by time: a tile draws both in one pass,
so no timestamp separates them. CPU cull and batching have no per-cascade part to split either;
the GPU cull's cost is the `cull` pass row.

## The bench

`crowd_extras` runs seven camera arms (`base`, `close-1`, `close-4`, `close-4-floor-nocast`,
`raised-0`, `raised-1`, `raised-4`) at 1,200 frames, so the composites still read 600 untimed ones; cascaded arms run
`SpanAndCascades`, the others `Span`. Each arm's JSON `cascades` block holds per-tile GPU and
record stats, `shadow_unsplit_ms`, `shadow_split_hull_ms`, `split_overhead_p50_ms`,
`tiles_sum_p50_ms`, `cull_pass_ms` and the cull views with rigid derived. `LUDION_CROWD_ARMS`
selects arms; a named selection skips the static and checkpoint sections (their keys `null`).
`close-4-floor-nocast` is close-4 with the floor out of the shadow maps (`"floor_casts": false`):
close-4 minus it is the floor's share per tile, a measurement, not a look the engine proposes.

```
cargo test -p ludion-engine --release --test it -- crowd_extras --ignored --nocapture
LUDION_CROWD_ARMS=base,close-4 cargo test -p ludion-engine --release --test it -- crowd_extras --ignored --nocapture
```

The same commands run on the M4.

**GPU state.** Each camera arm records the `nvidia-smi` P-state and clocks over its loop
(`gpu_state`, beside the run's idle `gpu_idle`). Compare render rows only between arms at an equal
recorded state: a GPU at its idle clock reports slower passes that are not the scene's cost. On a
machine without `nvidia-smi` (the M4) both are `null`.
