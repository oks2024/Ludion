# Plan: the crowd frame's cost — findings and ranked fixes

> Status: **findings recorded 2026-12-04; fixes D1–D4 shipped and re-measured 2026-12-05**
> ("After D1–D4"). Shipped:
> - D1: prepare split into phases, an opt-in in-loop GPU span and queue latency, per-frame upload
>   buffers reused on main frames (ranked fixes 3 and 4).
> - D2: a per-extract mesh loader memo (fix 5, meshes), the integer-exact about-face solver
>   (formation follow-up 2), the partial chokepoint update.
> - D3: parallel goal-route planning with a pooled A\* scratch (fix 1), restore adopting the coarse
>   layer (follow-up 3), the partial chokepoint update wired with the span-sector index (follow-up 1).
> - D4: the path-identical window A\* cut, P12, the mid-span goal-move lock fix and P17 (provisional)
>   (follow-ups 5 and 6, `plan_p99` below).
>
> Owed: `plan_p99` (1.5 ms limit, ~1.7 measured) with the portal-directed heuristic as its top
> option; the M4 twin of this measurement; a 3090 rerun with the GPU at working clocks (this one sat
> at P8 throughout, so its render rows are pessimistic); skin palette sharing, pending the owner's
> word on the look; the cull phase's suspects (Open); a quiet-box formation rerun after a red
> 8-thread-only step run between quiet-box checks, with file sync and an indexer running and CPU
> load up to 91% ("After D1–D4"): if it recurs, profile a scheduling outlier on the 8-thread path or
> give the gate headroom; the limit is not changed here.
>
> Request 0007's acceptance (99% of frames within 16.7 ms on both pinned machines) is not met:
> serial 0%, overlapped 98.3–98.7% on the 3090, the M4 not measured.
>
> An external game's request (the
> 2,000-soldier crowd frame misses 60 fps on the pinned RTX 3090) asked the engine to explain the
> rest of the frame. The measurement it needed shipped first:
> - the whole-frame loop's tick is split into its systems plus a before, between and after
>   remainder;
> - its render is split into prepare, encode, queue submit, wait and other;
> - both are on one clock (`WholeFrameProfile`, `dev-docs/profiling.md`).
>
> This file records what those splits show and the ranked fix list. Fixes are scheduled from it, one
> subtask each; the formation bench's ranked follow-ups have their own section.

## How it was measured

- **Bench:** `cargo test -p ludion-engine --release --test it -- crowd_bench --ignored --nocapture`.
  Two runs, one at a time.
- **Engine:** Lore 2576 plus the split instrumentation (uncommitted at measurement).
- **Settings:** RTX 3090, Vulkan, 8 threads (`LUDION_THREADS` unset), quality full, 1920 x 1080,
  1200 warmup ticks, 1200 measured frames.
- **Box state for both runs** (label: *loaded-desktop*):
  - CPU load 3–8% before each run, and no cargo or rustc running;
  - GPU 22–30% busy and at P5 (690 MHz) before each run, from another resident GPU user (an image
    generator and desktop apps);
  - 1.8 GB of VRAM in use.

  Numbers from this box state are comparable with each other. They are not comparable with a quiet
  box.
- **Per-frame columns** come from `profile_whole_frame`. The per-system samples used for phase
  correlation come from the same bench's `profile_engine` report. That report also hashes the world
  every tick (about 10.7 ms) and extracts a second time, so only its per-system columns are used.

## Headline at C1 (p50 / p99 ms; run 1 | run 2)

| row | run 1 | run 2 |
|---|---|---|
| serial (gated) | 20.33 / 26.95 | 20.79 / 27.73 |
| overlapped | 13.96 / 20.58 (61.8% within 16.7) | 14.44 / 20.90 (61.6%) |
| tick | 11.66 / 18.20 | 12.05 / 18.35 |
| ↳ crowd_move (motors) | 6.59 / 8.23 | 6.60 / 8.69 |
| ↳ nav_steer | 1.78 / 7.10 | 1.82 / 7.33 |
| ↳ physics_write + physics_step | 0.88 + 0.62 | 0.89 + 0.62 |
| ↳ nav_update, crowd_fight, spatial3d_rebuild | 0.39, 0.39, 0.24 | 0.39, 0.39, 0.24 |
| ↳ unattributed (before / between / after) | 0.34 / 0.46 (0.003 / 0.001 / 0.34) | 0.36 / 0.50 |
| extract | 2.28 / 2.54 | 2.29 / 2.61 |
| render | 5.61 / 7.48 | 5.68 / 7.64 |
| ↳ prepare (CPU) | 2.73 / 3.09 | 2.76 / 3.18 |
| ↳ encode + queue submit | 0.15 + 0.29 | 0.16 + 0.30 |
| ↳ wait (GPU) | 2.35 / 4.25 | 2.35 / 4.25 |
| ↳ other | 0.002 | 0.002 |
| GPU frame span (timestamps, separate loop) | 0.74 / 0.82 | 0.77 / 0.83 |

Verdict fail on both runs (0% of serial frames within 16.7 ms). 7 of 1,500 marchers stalled in each
run. The crowd-motors budget passed.

## After D1–D4 (p50 / p99 ms; run 1 | run 2)

Same bench and settings, Lore 2613 (plus `formation_bench`'s lap count), 2026-12-05. Box state for
both runs (label: *quiet-P8*): CPU load 3–8% before each run, no cargo or rustc running; GPU at P8
(210–315 MHz), 7–11% busy, 1.55 GB of VRAM in use, the image generator not resident. The GPU stayed
at P8 for the whole of both runs (110 of 110 samples, 210–240 MHz). CPU rows compare with C1's;
render and GPU rows do not (C1 ran at P5).

| row | run 1 | run 2 |
|---|---|---|
| serial (gated) | 21.23 / 28.02 | 21.05 / 28.45 |
| overlapped | 13.01 / 18.21 (98.7% within 16.7) | 12.93 / 19.01 (98.3%) |
| tick | 11.09 / 15.23 | 11.03 / 14.26 |
| ↳ crowd_move (motors) | 6.44 / 9.52 | 6.42 / 9.16 |
| ↳ nav_steer | 1.84 / 2.27 | 1.82 / 2.13 |
| ↳ physics_write + physics_step | 0.87 + 0.58 | 0.85 + 0.58 |
| ↳ nav_update, crowd_fight, spatial3d_rebuild | 0.36, 0.39, 0.23 | 0.37, 0.38, 0.22 |
| ↳ unattributed (before / between / after) | 0.35 / 0.49 (0.003 / 0.001 / 0.35) | 0.33 / 0.48 |
| extract | 1.91 / 2.15 | 1.91 / 2.17 |
| render | 8.15 / 12.71 | 8.14 / 12.60 |
| ↳ prepare (CPU) | 2.77 / 2.97 | 2.76 / 3.01 |
| ↳ ↳ palette, cull, batch | 1.13, 1.10, 0.38 | 1.13, 1.10, 0.38 |
| ↳ encode + queue submit | 0.14 + 0.28 | 0.14 + 0.27 |
| ↳ wait (GPU) | 4.94 / 9.52 | 4.93 / 9.41 |
| ↳ ↳ GPU span (in the loop) | 4.08 / 8.22 | 4.08 / 8.22 |
| ↳ ↳ queue latency | 0.87 / 2.50 | 0.86 / 2.41 |
| ↳ other | 0.003 | 0.003 |

- **Serial still fails** (0% within 16.7 ms): its median is about 21 ms, of which tick 11.1, extract
  1.9 and render 8.1. At P8 the GPU span alone is 4.1 ms, so most of the render rise over C1 is the
  idle clock, not code.
- **Request 0007's acceptance (99% of frames within 16.7 ms on both pinned machines) is not met:**
  serial 0%, overlapped 98.3–98.7% on the 3090, the M4 not measured. Overlapped was 62% at C1;
  its p99 (18.2–19.0) is still over. The path-and-steer burst is gone (`nav_steer` p99 7.1 → 2.2).
- **What dominates now:** the motors (`crowd_move` 6.4 p50, 9.2–9.5 p99, request 0005), which set
  the tick's tail and so the overlapped p99; then render prepare (2.8 ms CPU) and the GPU wait.

### Formation bench, decision 18 (before → after)

`formation_bench` at the same tree, three runs one at a time, the steady march at 1 thread (one
lap) and 8 threads (11 laps). GPU state before each run: run 1 P5 (1,035 MHz, 44% busy, just after
a crowd run), run 2 P8 (255 MHz, 10%), run 3 P8 (210 MHz, 9%). CPU load was 6% and 3% before runs 1 and 2; before run 3
it was not sampled. The table gives runs 1 and 3; run 2 is the red run below. "Before" is the last record in this file before
D2–D4.

| limit | value | before | after (run 1 / run 3) |
|---|---|---|---|
| coarse build, direct | 250 ms | not recorded | 183.8 / 185.7 |
| coarse heap | 16 MB | not recorded | 9.4 / 9.4 |
| group plan own-cost p99 (owed) | 1.5 ms | 1.784 / 1.740 | 1.758 / 1.719 |
| step + formation, median of lap medians | 1 ms | 1.034–1.061 (5 laps, red) | 0.969 / 0.963 (11 laps) |
| largest route | 16 KB | not recorded | 0.77 / 0.77 |

Other rows: 256-slot about-face solve 13.9 → 6.27 / 6.24 ms; blocker close / reopen `nav_update`
61 / 46 → 40.9 / 23.9 and 45.3 / 24.5 ms; restore `nav_update` with groups 544 → 382 / 375 ms.

- Runs 1 and 3 pass the step limit with about 3.5% headroom; their lap medians spread 0.94–1.05 ms.
- **Run 2 failed the step limit: 1.591 ms** (lap medians 1.55–1.66). Only the 8-thread columns
  moved: `nav_group_step` p50 0.58 → 0.89, `formation_step` 0.40 → 0.70, `nav_steer` 1.46 → 1.79 ms
  against run 1. The 1-thread steady sum was unchanged (p50 1.074 against 1.078 ms), as were the
  slot solves, the coarse build and the blocker rows, and all eleven 8-thread laps rose together.
  That points to a sustained interferer holding cores (file sync and an indexer were running; CPU
  load sampled during run 3 peaked at 91%), but it was not caught in the act. More laps do not
  shield the gate from an interferer that lasts the whole steady march.
- **Owed (owner):** rerun on a quiet box. If the 8-thread-only rise recurs, either the 8-thread path
  has a scheduling outlier to profile, or the gate needs headroom. The limit is unchanged.

## Findings

1. **The rest of the tick is small.**
   - Outside every system the tick spends 0.34–0.36 ms p50 and 0.46–0.50 ms p99. Almost all of it
     comes after the last system. By code reading that is the frame counter, compaction and the
     frame-boundary drains (`Engine::drain_frame_boundary`); the after column is not yet split. Before the first system and between systems is about 5 µs.
   - The named parts already covered the tick: the systems sum to 11.3 ms p50 against a 11.7 ms
     tick. The apparent gap came from comparing a hashing `profile_engine` run with the frame clock.
   - The tick p99 is set by the planning bursts in finding 2, layered on the motors' own tail.
2. **The path-and-steer p99 is a route-planning burst, as hypothesized.**
   - The bench's `crowd_march` switches one column every 24 ticks: 20 columns × 24 = the 480-tick
     period. That column's marchers get new goal cells together.
   - `nav_steer` plans those routes serially, in ascending entity order, at most
     `max_path_requests_per_tick` = 8 per tick (`plan_route`, `crates/ludion-engine/src/nav.rs`).
   - Grouping frames by `tick % 24`, `nav_steer` medians 5.9–6.4 ms on phases 0–5 (a burst can run
     to phase 11), against 1.6–1.9 ms on phases 13–23. That is identical with fighter-only motors,
     and both runs agree.
   - Plans per tick were not counted. Assuming the cap of 8 is reached, each A* plan costs an
     estimated 0.55 ms, a burst is 6–12 ticks of 8 plans, and a quarter of all
     ticks carry about +4.3 ms. That is the p99.
   - Group routes add their own share: window lengthening can cost up to 3 window searches per
     unit of the group-plan budget (`max_group_plans_per_tick`).
   - On the M4 it may simply be cheaper per plan; this was not measured here.
3. **Extract (2.3 ms) is mostly meshes and skin.**
   - `meshes` 0.92, `skin` 0.60, `place` 0.26, `poses` 0.12, `ui` 0.11, `lights` 0.09, and 0.10
     outside any phase.
   - Skin samples all 2,000 palettes every frame (about 23,000 joints), with none reused or shared,
     because each soldier's clip phase differs.
4. **Render is CPU prepare plus a GPU wait.** At C1 the wait was several times the GPU frame span
   (measured in a separate loop); D1's in-loop span accounts for all of it but about 0.9 ms.
   - Prepare (graph build, schedule, `prepare_frame`: per-frame buffers, bone palette, light
     clusters, cache resolves) is 2.7 ms of CPU.
   - Encode and submit are about 0.45 ms together.
   - The wait after submit is 2.35 ms p50 and 4.25 ms p99. The passes' own timestamp span is
     0.74–0.83 ms.
   - Prepare's phases (D1), ranked: `palette` > `cull` > `batch` (1.13, 1.10, 0.38 ms after D1);
     graph, lights and the rest are under 0.2 ms together. The ranking holds at any P-state.
   - The GPU span, now timed inside the loop on alternate frames, and the wait both swing several-fold
     with the GPU's P-state, which moves P5 ↔ P8 between runs on this box with a resident GPU user
     (span 4.1 ms at P8). Prepare's CPU time moves with it too (4.27 ms at P8 before D1's trim).
     **Compare render rows only at an equal recorded P-state.**
   - Queue latency (wait less GPU span) is about 0.9 ms p50, 2.4–2.5 ms p99.
   - Per-frame upload buffers are reused on main frames only. Derived frames (views rendered inside
     a frame) keep fresh buffers: reusing them would write a buffer before the main frame that
     reads it is submitted.
   - The earlier render p50 of about 3.5 ms (Lore 2566) came from the bench's previous clock. That
     clock used its own `Renderer` and `extract_present_scene`. Lore 2568 replaced it with
     `profile_whole_frame` (the engine's renderer, `extract_render_scene`). Render numbers across
     that change are not comparable.
5. **The tick p99 moving from 18.1 to 20.2 ms between Lore 2564 and 2566 was not code.** 2565 changed
   only the bench tests, and 2566 was a notebook. The same 2566 runs gave about 20.3 ms on the old
   clock too, so it is most likely box state (not re-measured). At 2576 the tick is 11.7 / 18.2 ms, after the motor work of Lore
   2573 and 2575.

**Arithmetic for the bar:**
- The serial composite cannot reach 16.7 ms by fixing the outliers: its *median* is 20.3 ms, of which
  tick 11.7, extract 2.3 and render 5.6.
- Overlapped is at 62% within. Its p99 (about 20.6) is tick + extract on burst frames.
- Removing the planning bursts alone should bring the overlapped p99 near 16–17 ms.
- Which count decides is still the game's open question.

## Ranked fixes

Wins are estimates for this box state and the 8-thread bench. "Lane B" is the concurrent
formations and group-movement work (`Plan/formations-and-group-movement.md`), which owns
`crates/ludion-nav`, `nav_group_step` and the member branch of `nav_steer`.

1. **Plan routes in parallel inside `nav_steer`.** **Shipped.**
   - Built: goal-route plans are picked serially, as before, then planned in parallel, and each
     job slot reuses a stamped A\* scratch. Every plan used to allocate three whole-grid arrays,
     and that was the real burst cost: a crowd plan expands at most ~170 nodes.
   - Result: `crowd_bench` `nav_steer` p99 7.10 → 2.20 ms on the pinned RTX 3090 (CPU quiet, GPU
     at P8), parallel planning and scratch reuse together, not measured separately. Results are
     identical at any thread count, pinned by a test.
   - The analysis below is the pre-fix record.
   - How: keep the serial, ascending-entity budget pick, run the picked `plan()` calls over
     `ludion_core::par`, and write the routes back in entity order.
   - Win: burst ticks drop from about 6 to about 2.3 ms at 8 threads, so roughly −4 ms tick p99 and
     −4 ms on both composites' p99.
   - Files: `crates/ludion-engine/src/nav.rs` (`nav_steer`'s plan loop, `plan_route`).
   - Determinism: low. Each plan is a pure function of the grid and the request, and the order of the
     budget and write-back is unchanged, so hashes stay identical at any thread count. Gate it with the
     nav thread-identity tests.
   - **Collides with lane B** (the same loop holds `member_plan`, and `nav_group_step` plans serially
     by the same rule). Sequence it after lane B lands, or fold it into lane B.
   - Alternative or complement: the game moves its columns to lane B's `NavGroup`, one route per group
     instead of 100 per column. That is lane B's work, and its stated budget is ≤ 1.0 ms per tick for
     20 groups of 100.
2. **Motors (`crowd_move`, 6.6 ms p50).** The largest single cost; request 0005 owns it. Listed for
   rank only.
3. **Split `prepare_frame`, then trim it.** **Shipped (D1).** Prepare p50 4.27 → 2.77 ms at P8;
   the cull phase did not move (suspects below, under Open). The rest is the pre-fix record.
   - First a non-fencing CPU seam in the renderer. `FrameObserver` fences per phase and would distort
     the clock, and `ludion-renderer` may not read a clock, so the observer must own it.
   - Then reuse the per-frame buffers (bone palette, instance and cluster buffers) instead of
     recreating them.
   - Win: an estimated 1–2 ms of render CPU (unknown until split).
   - Files: `crates/ludion-renderer/src/render.rs` (`prepare_frame_with`),
     `crates/ludion-renderer/src/frame_observer.rs`, and the whole-frame columns in
     `crates/ludion-engine/src/profile.rs`.
   - Determinism: none on the sim. Goldens must stay byte-identical.
   - No lane B collision.
4. **Explain the GPU wait.** **Shipped as a measurement fix (D1):** the in-loop GPU span and queue
   latency are their own columns, and the bench records the P-state (finding 4). No engine fix
   was taken. The rest is the pre-fix record.
   - Time the GPU frame span inside the whole-frame loop (a timestamp ring on `render_frame`, as the
     2565 clock did) and record the P-state per run.
   - Then decide between a measurement fix (report queue latency separately) and an engine fix
     (overlap upload copies, keep the GPU fed).
   - Win: up to about 1.5 ms of serial render. It may be box state, not code.
   - Files: `crates/ludion-engine/src/profile.rs`, `crates/ludion-render-graph/src/readback.rs`.
   - Determinism: none. No lane B collision.
5. **Extract meshes and skin.**
   - Parallelize the `meshes` phase over `ludion_core::par` in entity order. Let skin share palettes
     between instances on the same clip and quantized phase. That one is a look change, so it needs
     the owner's word.
   - Win: about 0.5–1 ms.
   - Files: `crates/ludion-engine/src/extract.rs`.
   - Determinism: none on the sim; the order of extracted instances must stay stable for goldens.
   - No lane B collision.
   - Shipped (meshes): a per-extract loader memo (successful loads only) in the serial meshes loop;
     extract p50 / p99 2.40 / 3.15 → 1.95 / 2.22 ms, meshes 1.00 → 0.61 ms. A parallel mesh build was
     measured no faster and worse at p99, so it was not kept. Skin sharing remains the owner's call.
6. **Frame-boundary drains (0.35 ms after the last system).** Profile `drain_frame_boundary`'s steps
   if the bar ends up within half a millisecond.
   - Files: `crates/ludion-engine/src/engine.rs`.
   - Determinism: medium, because the drains order hashed work. No lane B collision.

## Formation bench follow-ups (A3, request 0007)

Measured by `crates/ludion-engine/tests/formation_bench.rs` on the 1024 m river valley (20 units of
100) on the pinned RTX 3090, 8 threads. Every group plan is searched once: its window is pre-sized
when two more sectors hold a node of a span (`Coarse.span_sectors`, rebuilt with the chokepoints).

1. **Blocker close/reopen spike.** **Shipped.** `nav_update` 61 / 46 ms against 1.14 steady;
   `Chokepoints::compute` is ~15 ms of that and the span-sector index ~10 ms (a clearance-filtered
   scan of the 1M nodes).
   - Files: `crates/ludion-nav/src/choke.rs`, `Coarse::update` in `crates/ludion-engine/src/nav.rs`.
   - Win: make the chokepoint recompute partial (region-scoped), like the sector graph's.
   - Determinism: medium. The partial list must equal a whole recompute, ids and order included.
   - Built: `Chokepoints::update(grid, clearance)` recomputes the sets near the grid's changes and
     equals `compute` exactly (randomized test with merges, splits and id shifts); after a bridge
     close 21.4 → 8.8 ms. `Coarse::update` calls it in place of `compute`. The span-sector index
     no longer scans the grid: it maps the chokepoints' own span keys (`Chokepoints::span_keys`,
     centre lines and corridors) to their sectors. Both are exact, so no plan, route, hash or
     replay moves; a randomized test toggles blockers and rebuilt walls on a map with corridors and
     a T and checks both against a fresh compute and a full scan after every update.
   - Result on the pinned RTX 3090 (`formation_bench`, one run): `nav_update` close 61 → 41.5 ms,
     reopen 46 → 25.9 ms, steady 1.27 ms.
2. **256-slot about-face solve, 13.9 ms** (100 slots: 0.90).
   - Files: `crates/ludion-slots`, `formation_step` in `crates/ludion-engine/src/formation.rs`.
   - Shipped (option A, exact restructure): `assign` fills an `n × m` cost matrix once per call
     and defers each row's potential updates to the row's end, so a Dijkstra step makes one pass
     over the columns instead of two. All arithmetic is integer and ties still go to the lowest
     column, so every assignment is identical to the previous solver's;
     `crates/ludion-slots/tests/assign.rs` checks that against a copy of the previous solver over
     scatters, about-faces, mirrors, tie-heavy grids and clamped extremes. No hash, replay or golden
     moves. An unused-column list was tried on top and measured slower, so it is not built.
   - Measured by `assign_bench` in that file (release, median of 25 warm solves, on the reference
     box with other work running, so indicative): 256 about-face 5.9 ms, 256 scatter 2.1 ms, 100
     about-face 0.39 ms, 100 scatter 0.17 ms. The previous `assign` measured 14.5, 4.7, 0.93 and
     0.36 ms in the same harness. The test's copy of the previous solver keeps its working vectors
     local rather than in the scratch and runs faster than the shipped one did (9.6, 3.3, 0.61,
     0.27 ms), so the new solver is 1.6× that copy and about 2.4× the previous `assign`.
   - Not built, ranked for the owner. Either would move the world hash of any world whose formation
     about-faces:
     1. **Mirrored assignment on an about-face.** O(n), but once members are off their slots it is
        no longer the min-cost result.
     2. **Warm-started re-solve** from the previous tick's potentials. Still min cost, but the tie
        choice can differ from a cold solve.

     In this repository no committed replay, golden or pinned `WorldHash` involves formations. The
     tests that would re-run are `tests/formation.rs`, `formation_scenario.rs`,
     `formation_steer.rs`, `nav_group.rs` and `formation_bench.rs` in `ludion-engine`, and
     `crates/ludion/tests/formation_turn.rs`. An external game's replays that contain an
     about-face would move.
   - Determinism: the assignment stays a pure function of slots and agents.
3. **Restore re-pays the coarse build, ~190 ms** (`nav_update` 544 vs 355 ms). **Shipped.**
   - Built: an in-process restore or checkpoint adopts the departing coarse layer when the
     re-sampled grid is bitwise identical and the layer is current against it. Restore
     `nav_update` with groups 555 → 376 ms (grid only: 351 / 346 ms).
   - The bench's `restore_coarse_ms` column mostly measures restore work outside navigation; read
     the `nav_update` pair instead.
   - Still open: a restore across processes, and the grid re-sample itself.
   - Files: `crates/ludion-engine/src/nav.rs` (`Coarse::build`, the restore path).
   - Win: snapshot the derived layer, or build it lazily across ticks.
   - Determinism: medium. A restored world must plan exactly as the uninterrupted one.
4. **Resume the A\* across window lengthenings** (option C).
   - Files: `crates/ludion-nav/src/coarse.rs` (`refine_window`), `refine` in
     `crates/ludion-engine/src/nav_group.rs`.
   - Win: removes the remaining loop cost; a byte-identical alternative to pre-sizing. The bench's
     plans no longer lengthen, so it is worth little now.
   - Determinism: low, if the resumed search is byte-identical to a fresh one at the longer window.
5. **A follower holding a span paces at its hero.** Should it give up the span, or fast-cross it?
   **Shipped.**
   - P12 is built, Driver-confirmed: a unit with a goal entity that holds a granted span it is in or
     leaving walks with `stop_distance` 0, so it closes on its hero but never passes it (the route
     still ends at the hero); once the span is released, `stop_distance` applies again and it waits
     in place, with no back-off. A hero that dawdles on the span still holds the unit behind it
     (accepted). An external game's replays with an entity-goal unit holding a span move their
     `WorldHash`. Check-scale arrival 5,373 → 5,391, all from follow-up 6; P12 does not change it
     (5,391 with or without P12), since its follower is not held back by `stop_distance` there.
   - In the 256 m check scale a follower crossing behind its hero holds a bridge ~1,600 ticks while
     both directions queue (arrival 5,373 against 3,344 when a stall bug kept it back).
   - The follow path can spend one coarse plan per tick while the goal outruns a final window
     (bounded by `max_group_plans_per_tick`). Not built.
6. **A unit whose goal moves while it is mid-span lost its lock.** **Shipped.** The bug happens with
   P12 off. With the goal inside a span, the final window records it cut at the goal; the
   goal-follow path then moved only the last waypoint, so the record's `leave_at` stayed where the
   goal had been, and the record was released mid-span, letting the other direction in. That path
   now re-derives `leave_at` from the span's last node on the new last leg, so a `NavGroup` unit
   whose goal moves while it is mid-span keeps its lock until its rear clears. An external game's
   replays of that case move their `WorldHash`; check-scale arrival 5,373 → 5,391, a move from this
   fix, not from P12.
   - **P17 (provisional): an `arrived` unit holds the span it stands in.** An arrived route held
     nothing, so a follower that reached its stopped hero on the deck (any `stop_distance`), or a
     point goal parked on a span, let the other direction in over its column. A record cut at a goal
     inside its span now stays `inside`, and an arrived route holds it. An arrived entity follower
     also holds a span it is `leaving` until neither its anchor nor any member stands on it (its
     `left_m` stops growing on arrival), and reforms off it, so a narrowed column cannot keep itself
     on the span. An arrived point goal past the exit holds nothing, as before: holding by `left_m`
     there deadlocked a narrowed column parked with its rear on the span. Check-scale arrival stays
     5,391.
   - **A goal that steps back behind its follower is reached, not walked back to** (D5a). With
     `stop_distance` 0, a hero jittering just past an exit walked its follower back and forth, and
     each step added to `left_m`, releasing the span with the column still on it. While P12 is active
     (it holds a span it is in or leaving) the follower now stands `arrived` when its last waypoint
     is behind it on the leg; on the open road it still walks back. A span it is leaving never
     narrows it again once it has reformed, so its layout does not flip. Check-scale arrival stays
     5,391.
   - **Open (owner).** An `unreachable` hold after the hero despawns is never re-checked: if its
     members walk off the span, the record stays held until the goal changes (the physical release
     runs only for `arrived` followers). A point goal parked just past the exit with its rear on the
     deck still releases the span early (pre-existing, accepted). An arrived follower that reforms
     wide and then reopens to `following` stays wide with its rear on a narrow span until `left_m`
     reaches `keep`: P17 accepted this while arrived, and D5a extends it to walking. Owed: a test
     that members stay on walkable cells there.

### Decision-18 limits owed

`formation_bench.rs` lists them in `OWED`: a breach prints `OWED (decision 18, ...)` and does not
fail, a pass fails until the name is removed, and the JSON marks the limit `"owed": true`. The limit
constants are unchanged.

- **`plan_p99`: group plan own-cost p99 1.5 ms.** Measured 1.784 and 1.740 ms in two runs (max 1.905,
  1.778); crossing p99 1.905 / 1.778, same bank 0.355 / 0.294 ms. It was 4.95 ms before the span
  index.
  - Attribution (a timer probe over the 200 sampled plans, p50 / p99 ms, deficit cost on | off):

    | part | before the index, on | before, off | after the index, on | after, off |
    |---|---|---|---|---|
    | `plan_group` | 0.65 / 4.86 | 0.33 / 2.06 | 0.73 / 1.82 | 0.27 / 1.62 |
    | coarse search | 0.18 / 0.25 | 0.19 / 0.25 | 0.16 / 0.23 | 0.17 / 0.24 |
    | `reaches_span` | 0.030 / 0.073 | 0.031 / 0.053 | 0.001 / 0.001 | 0.001 / 0.001 |
    | `find_path_window` | 0.38 / 4.51 | 0.05 / 1.71 | 0.55 / 1.56 | 0.04 / 1.38 |
    | `string_pull_window` | 0.020 / 0.095 | 0.016 / 0.095 | 0.018 / 0.050 | 0.017 / 0.051 |
    | window searches | 1 / 3 | 1 / 3 | 1 / 1 | 1 / 1 |
    | expanded nodes | 2,832 / 25,200 | 179 / 10,188 | 3,425 / 9,659 | 179 / 7,704 |
    | records, cut, portals, apply | < 0.04 | < 0.04 | < 0.02 | < 0.03 |
    | lock pass, anchor walk | 0.002 / 0.004, 0.036 / 0.095 | same | same | same |

    The tail was 42 crossing plans searched three times: the id-node pre-size missed spans whose
    narrow nodes reach the window while their id node lies beyond it. What is left is one A* over a
    five-sector box, and the deficit cost multiplies its expansions by ~2.5 on the river bank.
  - Shipped: path-identical window A* constant cut. `find_path_window` takes one column lookup per
    expansion and derives each neighbour's column from the step; same arithmetic and heap order,
    checked bit for bit against the previous search over 600 randomized cases
    (`tests/window_identity.rs`). Two back-to-back A/B pairs on the pinned RTX 3090, another change
    to `nav_group.rs` in the tree: plan p99 1.92–1.94 → 1.70–1.74 ms, window crossing p99
    1.32–1.37 → 1.27 ms, expansions identical (crossing p99 7,704). Both pairs were taken on a
    shared box (a concurrent save or test run); the conclusion, ~0.2 ms over, holds in both.
  - Tried: pre-sizing the window (done, kept); a corridor mask on the window (no win, reverted); the
    span-coverage index (kept, 4.95 → ~1.8 ms); the window A* constant cut (kept: ~7 % on the window,
    ~12 % on plan p99, still ~0.2 ms over). `plan_p99` stays owed at ~1.70 ms; restating the limit
    (option 3) was not taken.
  - Remaining options, ranked (owner follow-ups):
    1. A portal-directed heuristic for the window A*, so the deficit cost stops flooding the bank.
       Gain unmeasured, perhaps ~2x fewer bank expansions. It changes pop order and tie choices, so
       it moves group routes in any world with `deficit_cost > 0`: the `nav_group.rs` and
       `formation_scenario.rs` tests (check-scale bounds), `sector_bench` and `window.rs`'s deficit
       test; no committed replay; an external game's `NavGroup` replays.
    2. The deficit cost precomputed per node in scratch, or dropped: off, the p99 is ~1.6 ms (a
       behaviour change).
    3. Restate the limit for a crossing plan: one A* over a five-sector box costs ~1.4 ms here.
       Not taken.

## Open

- Which count decides, serial or overlapped, is the game's choice (request open question).
- The M4 twin of this measurement is owed (pinned macOS box).
- The cull phase (1.10 ms) did not move with the buffer reuse. Suspects, unmeasured:
  `instance_bounds`'s skinned `world_box` (a `hypot` per joint; changing it risks goldens through
  the sun-cascade fit) and the `cull_item` build.
- The remaining callers that plan with a fresh whole-grid scratch: `nav_path`, `nav_distance`,
  `nav_reachable`, and member rejoins through `plan()`.
- Group plans still run serially; planning them in parallel needs a per-worker coarse scratch.
- Owner follow-up: name the holder a `queued` unit waits for (`NavGroupRoute.queued_behind`). Today it
  is read from the routes (`ludion docs group-movement`); a field appends to the component schema
  and moves `WorldHash`.
