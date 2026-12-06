---
description: Profiling hub: the three timing layers, the one report, the arming rule, layout, verify
---

# Profiling

**Scope:** How Ludion answers *what does a frame cost, and where did the time go* — the three
measured layers (sim per-system, GPU per-pass, transport encode/send), the two surfaces that
produce them (`ludion profile` offline, `profile.capture` / the `profile` channel live), the one
report shape everything speaks — including its offline-only `cluster` section — and the arming rule that makes measurement free when nobody is
watching. This doc ties `ludion-engine`, `ludion-render-graph`, `ludion-server`, `ludion-cli` and
the editor's Performance view together; each crate's internals stay in its own topic. Read it
before adding a timing site, before changing what a report carries, or when a number looks wrong.
Budget *files* and the CI perf gate are `ludion-cli` territory; the delivery path the transport
layer measures is `frame-streaming`; the determinism guarantees the profiler must not break are
`determinism`.

## Layout

- `crates/ludion-protocol/src/perf.rs` — the report types both producers fill: `ProfileReport`
  (`sim` / `gpu` / `transport` / optional sections, among them `assembly`, `exposure` and `checkpoints`, / `samples`), `ProfileWindowData` (+ `into_report`),
  `ProfileSamples`, `ProfileCaptureParams`, `DEFAULT_CAPTURE_FRAMES` (60), `MAX_CAPTURE_FRAMES`
  (3600, the absolute cap) and `MAX_CAPTURE_WALL_SECONDS` (60, the wall-clock bound).
- `crates/ludion-engine/src/profile.rs` — the **offline** driver: `profile_scene` loads a scene,
  drives warmup + N frames, medians them. `SEQUENTIAL_NAMES` (`world_hash`, `extract`,
  `command_drain`), `POST_GROUPS` (the post-stack pass grouping `--check` compares),
  `profile_cluster` (the clustered-forward light binning, offline only), `profile_replay` (a game's
  committed `.lrp` timed tick by tick through a `DriveHook`, sim only), `reduce_sim` (the shared
  median + `TimingTail` reduction both sim drivers call) and `profile_whole_frame` (the whole-frame
  loop; it ends each frame on `Renderer::wait_idle`).
- `crates/ludion-engine/src/load_observer.rs` — `LoadObserver`, the clock-free seam scene load and
  the asset cache report through (`LoadPhase`, `LoadKind`); its one clock-reading implementor,
  `LoadClock`, lives in `profile.rs` and fills `ProfileReport::load` (`measure_load`). Its
  `FrameLoadObserver` adapts the renderer's own `FrameObserver` (`ludion-renderer/src/frame_observer.rs`:
  `FramePhase::{Upload, GiBake}`, passed to `Renderer::render_observed`) onto the load phases. An
  observed frame fences the device after each phase so GPU time lands in the phase that submitted
  it; an unobserved frame submits exactly what it always did. The first cached extract after a
  world rebuild prefetches the world's assets in parallel (`AssetCache::prefetch`), and a map
  shared by several meshes is one `texture` decode. A rebuild keeps the cached assets the new world
  names (re-hashing their files first, `AssetCache::retain_referenced`); `reused` counts them, and `ludion_engine::gpu_uploads` shows what the load re-uploaded to the GPU (cache misses only). The one-shot `extract`/`extract_at` paths use
  the same prefetched cache, with no observer attached.
- `crates/ludion-engine/src/restore_observer.rs` — `RestoreObserver`, the clock-free seam a
  checkpoint restore reports its 16 phases through (`RestorePhase`, set with the `#[doc(hidden)]`
  `Engine::set_restore_observer`). Bench-only: no report field, wire field or engine clock; the
  `checkpoint_bench` test (`tests/checkpoint_bench.rs`) implements it and prints the breakdown.
- `crates/ludion-engine/src/perf_live.rs` — the **live** profiler: `LivePerf`, `FrameSample`,
  `PROFILE_WINDOW_FRAMES` (60), `LIVE_SEQUENTIAL_NAMES` (`extract`, `submit`), the crate's only
  live-path wall-clock site (`Span`).
- `crates/ludion-engine/src/engine.rs` — `Engine::perf: Option<Box<LivePerf>>` plus
  `perf_arm`/`perf_disarm`/`perf_armed`/`perf_take_windows`/`perf_take_capture`.
- `crates/ludion-engine/src/live.rs` — `sync_perf_arming` (subscription state → armed state),
  `publish_perf_windows`, `PendingCapture` + `flush_pending_capture` (the deferred reply).
- `crates/ludion-render-graph/src/pass_timing.rs` — `PassTimingRing`, the non-blocking 3-deep
  timestamp ring the live loop uses. `timings.rs` is its blocking counterpart, for `dump-timings`.
- `crates/ludion-server/src/perf.rs` — `ProfileHub`, `ProfileArm`, the encode/send rings, and the
  server-side injection that fills `transport` before serialization.
- `crates/ludion-cli/src/profile.rs` — `run` (offline) and `run_attach` (live), converging on one
  `finish` facade for `--json` / `--check` / `--perfetto`.
- `crates/ludion-cli/src/perfetto.rs` — `chrome_trace`: a pure `ProfileReport` → Chrome trace-event
  JSON serializer. Client-side by design; it is not a wire method.
- `editor/app/src/perf/` — `model.ts` (window ring, series extraction, chart layout), `colors.ts`
  (stable series colours), `trace.ts` (the TS twin of `chrome_trace`), `PerformanceView.tsx` +
  `TimelineCanvas.tsx`.
- `editor/personas/performance.md` — the Performance view's terminal persona.
- `crates/ludion-server/tests/perf.rs`, `crates/ludion-cli/tests/profile_attach.rs` — the wire and
  attach integration suites.

## Rules

- **Measurement is observation, never mutation.** Nothing a profiler measures may reach the world.
  An armed engine's `WorldHash` sequence and its recorded `.lrp` are bit-identical to a disarmed
  one's — asserted by `live_perf_does_not_change_world_hash` and
  `profiled_recording_is_byte_identical` in `perf_live.rs`, and by
  `observer_does_not_change_world_hash` for the offline driver. Break this and the profiler stops
  being usable on the artifacts (`.lrp`, goldens) the rest of the repo gates on.
- **Subscribing is the arming switch. There are no start/stop verbs.** A `profile` subscription (or
  a capture in flight) arms; the last unsubscribe or a disconnect disarms. This is why a client
  that dies mid-session cannot leave an engine armed, and why there is exactly one way to turn
  measurement on. Do not add a verb.
- **Disarmed costs nothing.** Engine-side that is one `Option` test per tick — no clock read, no
  allocation, no observer attached. Server-side it is one relaxed atomic load. A change that makes
  the disarmed path pay for the armed path's convenience is a defect.
- **A profiler must never stall what it measures.** `PassTimingRing` *skips* a frame's measurement
  only when the ring is full, rather than blocking on a readback: a dropped measurement is
  invisible, a stalled render loop corrupts every number in the report. (A graph over
  `MAX_PASSES` is not skipped; its passes are named and untimed.) Same reason the transport rings are
  capped and evict rather than grow. They hold one entry per frame (the largest sample wins) and cover a
  full capture, so the transport medians describe the same span as the sim and GPU sections. Every
  sample also carries the engine's frame timeline (`Engine::frame_timeline`, bumped by `scene.load`
  and `engine.restore`, not by a scene switch): a newer timeline clears the rings and an older
  one's samples are refused, since a load restarts the frame index.
- **One report shape.** Offline and live both produce `ProfileReport`; a window converts into one
  via `ProfileWindowData::into_report`. A budget file, a chart, and a trace exporter never learn
  which side produced their input. Adding a number means adding it to `ludion_protocol::perf`, not
  to one producer.
- **The report types live in `ludion-protocol`** even though three of the four layers are measured
  elsewhere, because all three reach a client only through the wire. Every number is a name plus an
  `f64`, so the crate's no-concrete-component-types boundary rule holds.
- **Transport is filled server-side, before serialization.** Every client — editor, CLI attach,
  MCP agent — reads the identical completed message; no client assembles layers itself. There is no
  client-private perf path, which is the parity gate applied to measurement.
- **`ProfileHub`'s mutex is never held across an `.await`.** Nothing in `ludion-server/src/perf.rs`
  is `async`, which is what makes the rule checkable by reading it. Callers time an operation and
  record *after* it completes.


## Dataflow

**Three layers.** *Sim* is per-system wall time through `ludion-ecs`'s clock-free `ScheduleObserver`
seam, plus the tick total and the sequential host spans beside the schedule. *GPU* is per-pass
timestamps. *Transport* is `encode_ms` (the QOI encode inside the frame router's blocking closure)
and `send_ms` (the write of one frame's bytes into a connection's WebSocket sink). Read `send_ms`
as **sink-write time, not delivery** — a client that stops reading shows up here as backpressure.
There is no `readback_ms`: the pipelined `StreamReadback` ring left no blocking readback to
bracket, and what submission costs shows up in the engine-side `submit` span. The editor's
Performance view can subscribe to `frames` (its own preview) to populate this section; the
encode/send it measures is that viewer's own delivery cost, not one the game pays when unwatched.
Transport columns are filed under the tick that produced the delivered image (the delivered index
minus one).

**View rows (offline only).** For each rendered secondary view the offline driver (`profile_gpu`) times the view in its own one-shot render (`Renderer::dump_view_timings_json`) after the measured loop, so the cull ring never sees it, and appends `view:<name>` (the view's frame-span median) then `view:<name>/<pass>` rows to `gpu.passes`. `frame_median_ms`/`frame_tail` stay the main graph's, `post_total_ms` and `[passes]` never match a `view:` row, and the live `PassTimingRing` and `render.dump_timings` carry none. No `ProfileReport` field: `PassTiming.name` is a free string, so the protocol schema is untouched (`Plan/secondary-views.md` D31).

**The GPU frame span.** `gpu.frame_median_ms` / `frame_tail` come from stamps the per-pass timing already
resolves, no new query: the hull (max − min of written stamps) of one frame's begin/end stamps
(`frame_span_ms`, `ludion-render-graph/src/timings.rs`). It is reported only where one queue timeline is
proved: (1) structurally, both timed paths (`collect_pass_timings`, `render_frame_unguarded`) record every
pass into one encoder and one submit, with the resolve in its own later submit after that work completes
(Metal has not written the last end stamp before then; the live ring files a completion callback and
resolves on a later collect, never waiting), and recorders get no queue; (2) by backend, Vulkan, Dx12 and Metal
report it and GL and browser WebGPU stay `null` (unpinned, quantized stamps); (3) per frame, on the data: a
last stamp not after the first (counter reset) or an unwritten (`0` / all-ones) first or last stamp drops
that frame; a pass that draws nothing writes no end stamp on Metal, so a graph whose last pass draws
nothing reports `null` there. The hull rather than last end minus first begin because a tile-based GPU may start an
independent pass before the first or end it after the last; an unwritten interior stamp is ignored.
Per-pass medians are not additive (Metal overcounts), so the span is the frame cost. Offline, the
tail's `max_frame` is the position among the repeated renders of one extracted frame.

**The whole frame (offline only).** `profile_whole_frame` is opt-in (`ProfileOptions::whole_frame`,
`--whole-frame`, or a budget naming `whole_frame_p99_ms`); when on, it runs last in
`profile_engine_with`, on its own warmup + N ticks: tick (`advance_live_observed`), extract at 1920x1080, one
`render_frame` with a reused readback ring, then `Renderer::wait_idle`; every second frame (odd
measured positions) also writes pass timestamps, collected after its bracket, so the untimed half is
the plain frame. `ProfileReport.whole_frame` keeps
the columns and two composites: **serial** = tick + extract + render (what `whole_frame_p99_ms`
gates) and **overlapped** = max(tick + extract, render), informational. Both are defined only on
`WholeFrameProfile` (`serial_ms`, `overlapped_ms`), whose doc lists what each leaves out. Running
last leaves every other section's numbers unchanged; off, the run ticks exactly as before. Absent
live, on replay, without an adapter and when not requested (each a distinct `L4036` reason).
The observed tick fills `system_names`/`system_ms` and the before, between and after remainder
columns, tick = systems + `unattributed_ms`; with no hash and no extra extract it subtracts on the
frame clock, unlike `sim.systems`. The `render_*` columns split render into prepare (derived: the
call minus the graph's `Total` segment), encode (allocate + record), queue submit and the GPU wait;
`render_other_ms` is the remainder. Prepare splits further into `prepare_phase_names`/`prepare_phase_ms`
(`graph`, `views`, … `draws`, `FramePhase::ALL` order) from a non-fencing `FrameObserver`
(`fences() == false`: GPU phases do not poll, CPU phases never do, so the frame waits on nothing
new); the remainder is `prepare_unattributed_ms`. `render_gpu_span_ms` is a timed frame's pass span
(`None` untimed or lost), and `render_queue_latency_ms` = wait − span is the wait no pass covers: GPU
start latency, copies queued before the first pass and completion signalling.
`WholeFrameTiming::SpanAndCascades` also splits the sun's cascades on every second timed frame and
fills per-pass, per-tile and cull-view columns: `ludion devdocs profiling-cascades`.
The field is serialized but `#[schemars(skip)]`, so neither schema hash moved and the generated TS
lacks it; folding it into the schema is owed to the next owner-approved re-record round.

**The `load` section** is offline only: `Engine::observe_load` (or `EngineBuilder::observe_load`) arms
a `LoadClock` before the scene load, and a disarmed host reads no clock for loading. Its phases are
exclusive self-times, and its decoded/cooked/reused/bytes counters are deterministic. `cooked` counts
KTX2 reads from the cooked store (texture only) apart from `decoded`; `bytes_read` covers both.
`probe_bake_ms` is the `ProbeBake` frame phase (capture plus prefilter of probes the store missed,
fenced per probe); `ProfileReport.probes` is `{ hits, captures }` of the last resolve, offline and on a
live capture. `hits` is 0 on the Fresh paths by design. `ludion render --dump-probes` times each probe
with `SpanClock`, the same phase observed per span.

The offline driver, live channel, `profile.capture`, tails, the `cluster` section and the Perfetto export are `ludion devdocs profiling-capture`.

## Verify

```
cargo test -p ludion-engine perf_live      # arming, windows, and both determinism proofs
cargo test -p ludion-server --test perf    # ProfileHub: disarmed records nothing, refcounting, columns
cargo test -p ludion-server --test wire    # the channel and the capture over a real socket
cargo test -p ludion-cli --test profile_attach   # --attach, --check, --perfetto against an in-process server
cargo test -p ludion-render-graph          # PassTimingRing (GPU-skipping where unavailable)
node scripts/check.mjs                     # the whole local gate set
```

A live end-to-end check, which no test performs: serve a scene, subscribe, capture.

```
ludion serve --scene examples/gallery/lights-stress.yaml
ludion profile --attach ws://127.0.0.1:9411 --frames 180 --perfetto trace.json
```

The report should carry the game's own system names; `trace.json` opens at ui.perfetto.dev with
four labelled lanes and no overlap warnings.


## Gotchas

- **A pass with a `null` median while `timestamps_supported` is true means the graph exceeded `PassTimingRing::MAX_PASSES`:** its passes are named and untimed. A budget with GPU lines fails `L4019` on such a run, and `sampled_frames` counts timed frames only.
- **Windowed present left the sim thread.** A window is drawn by the presenter thread on its own renderer; the profile report and `--dump-timings` measure the sim-side renderer (the stream's), never the window's.
- **On a tiled GPU, adjacent passes' timestamps overlap, so per-pass medians split shared time and
  must not be summed.** Seen on the M5 (unpinned) on `shafts`/`shafts_blur`: 0.747/0.738 ms in
  `post-full`. Read a feature's cost from `gpu.frame_median_ms` deltas against a matching off arm,
  as `crates/ludion-engine/tests/scatter_bench.rs` does.
- **Debug-build numbers are not comparable to a release budget.** QOI encode in particular is an
  order of magnitude slower unoptimized (see `frame-streaming`). Profile in `--release`, on the
  hardware the budget was calibrated on, at the scale it was calibrated at.
- **Nor are numbers taken at different worker counts.** `sim.threads` records what the measured sim
  ran on, and it varies per machine by design (`LUDION_THREADS`, a host's `--threads`, else the
  machine's capped available parallelism). Two reports are comparable only at equal `threads` — pass
  `--threads N` explicitly whenever a measurement is going to be compared with another, and read the
  field before believing a regression (a budget with a `threads` key refuses a mismatch, `L4020`). It is `null` only in a report predating the field. Results
  themselves never depend on it: the sim is bit-identical at any count (see `determinism`).
- **`send_ms` is sink-write time.** It includes a non-reading client's backpressure and excludes
  kernel-to-client delivery. Text messages are not timed at all.
