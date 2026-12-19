# Plan: Web Export (wasm32 + WebGPU)

> Status: **evaluated, paused — 2026-12-18.** Nothing of the export is built. A compile and browser spike showed that compiling and download size are not the problem; the runtime host is work of ordinary size, and Chrome refuses the engine's GPU device because the renderer uses five bind groups. The fix would cost every platform, so the export waits for Chrome. This plan records what was measured, what was only inferred, and how to restart.
>
> The `fwidth` shader fix the spike found is valid on every platform and does not wait on this plan.

## Trigger criterion

Restart when **Chrome's WebGPU adapter grants the engine's bind-group count**: `maxBindGroups` at least what `engine_limits()` asks in `crates/ludion-render-graph/src/execute.rs` (5 when evaluated).

## Scope as evaluated

- The **player only**: an exported game running in a browser. No editor, CLI, wire server or MCP.
- **One thread.** No wasm threads, so no shared memory and no cross-origin isolation headers.
- **WebGPU only.** No WebGL fallback.
- Excluded: the tooling paths (checks, sheets, traces, import sync, shader reload).

The test games were four small grappling-hook games made with Ludion by different models. The compile and size numbers come from one of them.

**Reading the marks.** *Measured* means run on an Apple-silicon Mac: a build, a link or a browser call. *Inferred* means from reading code, with nothing executed. No game has run in a browser.

## Findings (measured)

### Compile and link

The game library (`--no-default-features`) type-checks for `wasm32-unknown-unknown` after two configuration changes, and links after a third step.

| crate | error | cause | likely fix |
|---|---|---|---|
| `ctrlc` (via `ludion`) | 7 errors | no platform module | non-wasm target dependency and one `cfg` |
| `ludion-renderer` | 4 × E0277 in `presenter.rs` | wgpu's web types are `!Send` | wgpu feature `fragile-send-sync-non-atomic-wasm` (valid only without wasm threads) |
| `zstd-sys` (via `ludion-protocol`) | link only: 16 `ZSTD_*` symbols left as `env` imports, **no error** | the archiver does not index wasm objects (Apple `ar`) | a wasm-capable `llvm-ar`, or gate zstd out of the player |

The zstd one is silent: `check` passes, the module links, and it would fail at instantiation. Linking the objects by hand left no `env` imports. The C compile needs a clang with a wasm target; Apple clang worked, Windows would need LLVM.

Physics (rapier, rayon-core), audio (cpal) and the font crates compile as they are.

### Size

One game, linked as a `cdylib`, names stripped:

| build | raw | gzip -9 | brotli 11 |
|---|---|---|---|
| default release | 28.9 MB | 7.4 MB | 4.5 MB |
| `opt-level=z`, LTO, 1 codegen unit, `panic=abort`, zstd linked | **15.6 MB** | **4.9 MB** | **3.4 MB** |

The default-release row has zstd unresolved, so it is slightly low. `wasm-opt` was not run. Excluded: the JS glue, the web host code and the game's content (268 KB of scenes).

This is a real link but not a running program: to stop dead-code removal from deleting the engine, file reads were stubbed with opaque empty results and the thread spawns on the path were removed, then the boot → surface → audio → live-loop chain was rooted. Symbol names confirm renderer, physics, scene parser and audio survived.

### Browser limits

Chrome for Testing 159 (headless) and the WebKit of Safari 27.2 (through a web view, not the Safari app).

| limit | engine asks | WebGPU default | Chrome adapter | WebKit adapter |
|---|---|---|---|---|
| `maxBindGroups` | 5 | 4 | **4 — `requestDevice` refused** | 11 |
| `maxVertexAttributes` | 22 | 16 | 30 | 30 |
| `maxSampledTexturesPerShaderStage` | 21 | 16 | 48 | 44 |

The first row is fatal as it stands: `engine_limits()` is requested for every device, so Chrome gets no device at all. The other two raises fit both browsers. The per-stage counts of the pipeline layouts the renderer tests build also fit Chrome: storage buffers 8 (compute) and 7 of 10, samplers 5 of 16, uniforms 6 of 12. Both browsers offer BC and ASTC texture compression.

Ten pipeline layouts have five groups: `mesh`, `prepass`, `shadow_cutout`, `silhouette_mask`, `terrain`, `terrain_prepass`, `terrain_receiver`, `terrain_shadow`, `decal_lit` and `decal_receiver`. Group 4 holds the per-draw material, terrain or lit-decal set; groups 0–3 are camera, lights, sun and shadows, and environment.

### WGSL

106 distinct shader sources were captured at `create_shader_module` while the `ludion-renderer` and `ludion-render-graph` library tests ran, composed as the renderer composes them. A variant no test builds is not covered.

- 105 compile cleanly in both browsers, with no warnings.
- 1 fails in both: `ground_marker.wgsl` calls `fwidth` in non-uniform control flow. With the call hoisted above the branch, 106 of 106 compile.

**Pipelines were not created**, only shader modules.

naga is not needed to translate shaders on the web: wgpu's WebGPU backend hands WGSL straight to the browser. It stays linked for the desktop shader reload, about 60 KB that could be gated.

## Runtime blockers (inferred)

These compile and would fail in a browser.

| site | what | likely fix |
|---|---|---|
| `ludion-render-graph/src/execute.rs` | `block_on` for adapter and device | async constructor; native wraps it in `block_on` |
| `ludion-renderer/src/ibl.rs` | `block_on` of an error scope while building the renderer | skip the scope on web, or await it |
| `ludion-renderer/src/presenter.rs` | attaching a surface always spawns a presenter thread with a condvar mailbox | a `step` driven per animation frame |
| `ludion-engine/src/live.rs` | `live_loop` is a blocking loop parked in `select!` | split into a pass and a park |
| `ludion-audio/src/lib.rs` | a playback thread running a blocking event loop | a pollable sink on the main thread; cpal's `wasm-bindgen` feature |
| `ludion-physics/src/world.rs` | builds its own one-thread rayon pool; spawning is unsupported, so the first physics step panics | one `cfg`: keep rayon's current-thread fallback |
| `Instant::now` in engine, renderer, render-graph and audio | panics | `web-time` |
| `ludion-core/src/atomic.rs` | `process::id()` panics on the save path | part of the write seam |
| `std::fs` | every call returns `Unsupported` | a read/write seam |
| reflection-probe capture in `ludion-renderer` | synchronous GPU readback; waiting does nothing on the web | ship a baked probe store, or refuse with a diagnostic |

Also: wasm is `panic=abort`, so recovery from a panicking command does not exist there, and `eprintln!` output goes nowhere without a console hook.

## The host-loop split

The tick is the easy part. `live_loop`'s locals (next tick, paced speed, egress state, pending capture, tick stamp, pending input and motion) become a `LiveLoop` struct with `pass()`, the loop's steps as they are, and `park_timeout()`. Native stays `loop { pass(); select! }`; the web calls `pass()` once per animation frame. The presenter takes the same shape (`run_loop` → `step()`).

`embed.rs` is **not rewritten**. `Embedded` is a host that owns a thread and joins it on stop, so the web does not use it. A new web host sits beside it and calls the same `prepare_game_engine`, `TouchMapper` and `LiveLoop`.

Games would not change. `ludion export web` would generate a wrapper crate in the output folder that depends on the game library and passes `game::game()` to the web host, as the other exports do. The `cdylib`, release profile, glue and lockfile live in the wrapper. A game that itself uses `std::fs`, time or threads would still fail on the web.

The presenter, the audio sink and the file seam are most of the work.

## Durable footprint

What a full export would leave behind.

**`cfg(target_arch = "wasm32")` exceptions.** The engine allows nothing platform-shaped in `crates/` beyond one rumble backend, so this is a decision to take before restarting. A `web` cargo feature can carry most of the code, but target dependencies still need `cfg` in the manifests.

- `ludion`: `ctrlc` off wasm, and the web host module.
- `ludion-render-graph`: the async boot entry.
- `ludion-renderer`: the error scope, and no presenter thread.
- `ludion-engine`: surface attach without a thread.
- `ludion-audio`: the web sink.
- `ludion-physics`: no custom pool.
- The file seam's web backend.

**The file seam.** One small module in `ludion-core`: `read`, `read_to_string`, `exists`, `read_dir`, `write`. Native passes through to `std::fs`. The web reads from an in-memory map filled from the output folder before boot, so reads stay synchronous; saves go to `localStorage`. About 30–40 call sites on the player path would move to it (an estimate from a regex count): asset bytes, scene, prefab and map loads, fonts, sprite sheets, cooked maps, manifest, quality, and the save files, which are also the only writes. The lasting cost is that new player-path code must use it, so it needs a lint gate (clippy `disallowed_methods`) or it will rot.

**New dependencies and tools.**

- `web-time` wherever the player path reads a clock (it re-exports `std::time` natively).
- `wasm-bindgen`, `wasm-bindgen-futures`, `web-sys`, target-gated.
- The `fragile-send-sync-non-atomic-wasm` feature on the workspace `wgpu`.
- Build tools: `wasm-bindgen-cli` matched to the lockfile, and `llvm-ar` with a wasm clang unless zstd is gated out.

Desktop and iOS behaviour is meant to stay the same. The risk is in the refactors: live loop, presenter and GPU boot are hot shared code, to be moved without logic changes and proven by the existing tests, replay hashes and goldens.

## Phasing, if restarted

Start by re-running the browser check: limits, shader compilation, and this time pipeline creation.

1. **Tick split.** `LiveLoop` and the presenter `step()`, native only, no behaviour change.
2. **Async boot and file seam**, with the lint gate.
3. **Web host and `ludion export web`**, including the audio sink.
4. **The games.** Run the four in Chrome, WebKit and Firefox.

## The ruling, and what was not taken

The owner's ruling: no engine-wide fold to 4 bind groups, and no rule capping the group count. The engine stays free to add a 6th group when that makes sense, and capping it for one browser is "way too limiting". The export is paused because "it's not worth the limitations".

- **The fold** (merge the lights and sun/shadow groups, then move group 4 into the freed slot; about a dozen renderer files, not tried): it would limit every platform, since one set of shaders and layouts serves them all.
- **A web-only regroup:** a second layout set to keep in step forever, and it still caps the web build.
- **WebKit and Firefox only, with videos for Chrome visitors:** it misses the main browser the demo is for, and Firefox was untested.

## Open questions

- Pipelines were never created in a browser, so layout, vertex-state and texture-format mismatches could still appear.
- Whether a web `WorldHash` matches native is untested.
- Firefox, and any browser on Windows (D3D12), are untested.
