---
description: Hosting a scene: the run flags, attaching a viewer or MCP, render.bounds, in-process recording
---

# Running and observing

**Scope:** Running your game as a live host and observing it — the flags, the peers that attach, the text-legible `render.bounds` answer, profiling, and recording a replay. The headless test loop is verify-loop; the raw socket is wire-protocol.

```
cargo run -- --scene scenes/main.yaml            # host it live
cargo run -- --scene scenes/main.yaml --paused   # bind, but don't tick (a deterministic attach point)
cargo run -- --scene scenes/main.yaml --record run.lrp   # record the session for replay
cargo run -- --scene scenes/main.yaml --restore snap.json   # boot from an engine.snapshot file instead of the scene; prints `restored frame=<N> report=<JSON>` (or `restore failed: …`, then loads the scene) before `listening on`
cargo run -- --scene scenes/main.yaml --addr 127.0.0.1:0 # OS-chosen port (printed on the first line)
cargo run -- --scene scenes/main.yaml --window           # also open a native window on this scene
cargo run -- --scene scenes/main.yaml --window --fullscreen  # ...borderless fullscreen (needs --window)
cargo run --release -- --profile 60                      # profile 60 frames headless, print the report, exit
cargo run --release -- --profile 60 --profile-check budgets/pinned.toml  # ...and gate on a TOML budget
cargo run --release -- --replay-frames run.lrp --frames-out clip/ --from 0 --to 1800  # render a replay to a PNG sequence
cargo run --release -- --profile-replay run.lrp --from 300 --to 900  # time a replay tick by tick: worst frame, p99, per-frame series
cargo run -- --scene scenes/main.yaml --check-scene       # validate it against *your* registry, exit
cargo run -- --scene scenes/main.yaml --render-out frame.png --frames 120  # render frame 120 of your game, exit
```

A `scene.load` starts at frame 0 and keeps the pause and the speed, so a `--paused` host stays
paused: send `sim.resume` to run. The one pause that ends with the load is one no client asked for: a
panic's in a running game, or the one left by a replay whose return failed.

The first stdout line is machine-parseable: `listening on ws://127.0.0.1:9411`. The process hosts the
scene over the wire until Ctrl-C, until a `Shutdown` request from one of your systems (below), or,
with `--window`, until the window closes. On macOS and Linux, SIGTERM and a closed terminal (SIGHUP)
stop it as Ctrl-C does, with exit code 0; `nohup` does not keep a host alive, so run it under a
supervisor (or, on Linux, `setsid`). A second Ctrl-C or signal exits at once with 130 if it comes
500 ms or more after the first (an earlier one is ignored); a Ctrl-C held that long does too, and can
cut the save. On Windows, closing the
console window or logging off ends the host without a save. A sim that does not stop, or a
load that does not end, within 5 s is reported as `L4022` and the host exits non-zero. With
`--window`, a load is given up on after 14 s with a listener and 7 s without one. A load that ends
after the stop runs no tick. Peers attach to that address:

- **The viewer** (`editor/app`, Tauri + React) — a human's live viewport: streaming frames, an entity
  inspector, input injection. Read-only; everything it does is a protocol command.
- **`--window`** opens the game's own native OS window in-process instead: the render thread blits
  the same offscreen frame any viewer streams straight into that window's surface (no protocol
  round-trip), while the listener still binds so a peer can attach alongside it; keyboard/mouse/
  gamepad still feed back as `input.inject`. Closing the window (or Ctrl-C) stops the host. Title, size,
  extent, fullscreen and cursor: `ludion docs desktop-window`.
- **`--profile <N>`** does not host at all: it drives the scene headless for a warmup then `N`
  measured frames **with your game's own systems running**, prints one `ProfileReport` JSON (median
  per-system sim time, per-pass GPU time, and the sim frame total), and exits. A system that panics
  during the run, warm-up included, ends it with `L4007` and exit 1: no report, no budget verdict. This is the in-process
  twin of `ludion profile` — the CLI links no game code, so only this path can time *your* systems by
  name. Add **`--profile-check <BUDGET.toml>`** to gate on a budget (an optional `threads` worker count and `quality` preset, `full` when absent, each refused on mismatch with `L4020`; an optional `frame_total_ms`, a
  `[systems]` table, a `[passes]` table and a `[views]` table (a `RenderView`'s GPU span, keyed by its name) of millisecond ceilings, plus `load_total_ms` for the
  scene-load wall time; `frame_total_max_ms` and a `[systems_max]` table gate the worst frame
  instead of the median; `gpu_frame_ms` and `gpu_frame_max_ms` gate the GPU frame the same way;
  `whole_frame_p99_ms` gates the p99 of tick + extract + render with a GPU wait, `L4036` without an adapter; the
  whole frame is opt-in: `--whole-frame` measures it, and a budget naming the key turns it on): any
  over-budget line is an `L4005` and the process exits non-zero. Measure in `--release`; a debug build's numbers are not
  comparable to a release-calibrated budget.
  **Read the GPU frame from `gpu.frame_median_ms` (with `gpu.frame_tail`), never from the pass sum.**
  Per-pass medians are a regression instrument and may overlap, on Metal overcounting by up to ~3x on
  a post-heavy chain, so do not add them up. The frame time is `null` without timestamps or on a
  backend that cannot prove one queue timeline. It spans
  first timed pass start to last timed pass end, so uploads before the graph and present after it are
  outside it, it can exceed the pass sum on a serial GPU, and frames failing the per-frame guard are
  left out of the median. `sim.frame_total_median_ms` is the sim side only and excludes the GPU.
- **`--replay-frames <FILE>`** does not host either: it drives a committed `.lrp` frame-by-frame
  through *your* engine builder and renders each stepped sim frame to a zero-padded PNG
  (`frame-00000.png`, …) under **`--frames-out <DIR>`**, so `ffmpeg` can assemble a gameplay clip
  (`ffmpeg -framerate 60 -i frame-%05d.png clip.mp4`). Offline and headless — no window, no audio, no
  server — and it never persists a profile. The scene comes from the replay header, so no `--scene` is needed. The frame
  window is **`--from`/`--to`** (inclusive, absolute sim-frame indices; frame 0 is the initial
  post-load world, and the sim always drives from 0 since replay state is cumulative); omit them to
  render the whole session. Resolution is **`--width`/`--height`** (default 1920×1080). A window past
  the replay's final frame is an `L3021`, and so is a replay with an `engine.restore` or a
  `scene.load` after its first tick (it resets the frame numbering); no GPU adapter is an `L2003`.
  This is the CLI seam behind the engine-level `ludion_engine::replay_render_frames`; a tool that
  renders its own frames is `ludion docs offline-frames`.
- **`--profile-replay <FILE>`** times a committed `.lrp` tick by tick through *your* engine builder and
  prints one `ProfileReport` JSON — the answer to "which system hitches, and at which frame?", which a
  median hides. Every system, sequential cost and the frame total carries a `tail` (`max_ms`,
  `max_frame` — the frame the worst sample came from — and nearest-rank `p99_ms`) beside its median, and
  `samples` is the per-frame series (`frames`, `system_ms`, `frame_total_ms` columns). **`--from`/`--to`**
  pick the measured window (inclusive sim-frame indices, as for `--replay-frames`); earlier ticks run
  unmeasured and count as `warmup_frames`. Sim only: the report has no GPU or cluster section. Headless,
  the scene comes from the replay header. Add `--profile-check` with `frame_total_max_ms` /
  `[systems_max]` to gate the worst frame; a window outside the recording is an `L3021`, as is a
  window that measures no frame (`--from 0 --to 0`: no tick produces frame 0) and a replay with an
  `engine.restore` or a `scene.load` after its first tick. Engine-level:
  `ludion_engine::profile_replay`. Measure in `--release`.
- **`--check-scene`** and **`--render-out <PNG>`** host nothing either: they are `ludion check-scene`
  and `ludion render --scene` run against **your** registry instead of the built-in one, so a scene
  naming your components answers instead of failing `L1013` (the CLI links no game code — that is the
  whole difference). `--check-scene` parses and validates `--scene` (else the builder's default scene), printing each diagnostic
  rustc-style and then `<path>: OK (N entities, M components)` or `<path>: N errors found` (errors
  only: a warning prints and never fails), and exits 0 or 1 — no GPU, no window, nothing
  instantiated; it opens every mesh, voxel, assembly, collider-mesh, mesh-texture and decal-map file the scene names (`L1101`). `--render-out` writes one frame of the same scene to that PNG at
  **`--width`/`--height`** (each axis falling back to **`--render-size`** / `LUDION_RENDER_SIZE`,
  then the builder's render size). The image extent is also the `RenderExtent` your systems see, so anchored UI
  lays out as in a window of that size. It renders after **`--frames <N>`** ticks of
  **your game's own schedule** — `N` game ticks, systems and all, so the frame can be
  an early wave or a boss phase rather than the scene at rest. `--quality` applies, and no adapter
  means `L2003`. A one-line load summary (milliseconds per phase, then what was decoded) goes to
  stderr on every run. The CLI's `ludion render --frames` stays the built-in-only twin (its ticks run only the
  engine-installed systems — path followers and the scene's `physics:` block — never your game's).
  Both require `--scene` and conflict with hosting and every other mode here — the two cheapest
  gates an agent has: *is my scene valid*, and *what does it look like*.
- **`ludion render --scratch --scene <file>`** (or `--model`, `--sprite`, `--atlas`, `--font`,
  `--paired`) writes one PNG below `.ludion/scratch/render/` of the document's project, replacing the
  last one of that document, and prints its path; documents whose paths differ only in the last
  extension (`c.yaml`, `c.yml`) share one picture. It writes nothing else in the project (`--set`,
  `--sweep` and `--swatch` on a model use temporary files that are removed again): `--out` and
  `--dump-*` are refused, and so is a link on the way to the picture, which `LUDION_FOLLOW_LINKS`
  does not change. A picture over 8192x8192 px of area, or over 3600 ticks (60 seconds) asked of
  `--frames`, `--at` or `--time`, is refused too.
- **ludion-mcp — your eyes.** The MCP adapter turns the wire protocol into agent tools. A screenshot
  *is* how you see the game. Register it and point it at your running engine:

  ```
  claude mcp add ludion -- ludion-mcp --url ws://127.0.0.1:9411
  ```

  Tools mirror protocol methods: `sim_step`, `sim_hash`, `render_screenshot` (returns the frame as an
  image), `render_bounds`, `input_inject`, plus `ludion_status`. Start `cargo run -- --scene …`
  first, then drive it. Details: `ludion devdocs ludion-mcp`.

**Scripted input over the wire** is `input.inject` — the same command the sim-assertion test uses,
carrying `{"kind": "key_down", "key": "Right"}`. Inject at a frame, step, screenshot, assert.
A `frame` the sim has already run is refused (`L3005`); omit it to apply at the next tick.
Analog values (sent as bit patterns in `value_bits`/`position_bits`/`delta_bits`) must be finite,
sticks in `[-1, 1]` and triggers in `[0, 1]`, or the inject is refused (`L3005`).

**Verify what you drew — without a screenshot.** `render.bounds` (MCP tool `render_bounds`) is the
text-legible answer to "did my sprite land where I meant". It returns, for every renderable entity
under the current camera (the scene camera with a presentation `CameraOffset` applied; `camera: "view"` is not offset), its world-space AABB and its `screen_rect` in pixels (`{x, y, w, h}` at the
render size), plus `on_screen` — and a `null` rect when the thing is behind the camera. An entity hidden by
`Visibility` is still reported, with `hidden: true` (the key is absent otherwise). Pure CPU, so
it answers even with no GPU. A voxel model or voxel assembly is boxed by its grid, a mesh or
skinned assembly by its vertex extent at rest (not a posed or animated one); a document that does not load
gets a unit box instead, so the query still answers for a broken scene. A first-render geometry mistake becomes a diff you can read:

```
# entity 2's screen_rect is {x: -80, y: 96, w: 64, h: 64}, on_screen: false
# → it drew off the left edge; its Transform.x is too small. No image needed to see that.
```

**Recording in-process (the agent-friendly path).** `--record` suits a hosted session, but a test
shouldn't have to spawn and Ctrl-C a child process to produce an `.lrp`. The same API is public:

```rust
engine.set_recording(std::fs::File::create("run.lrp")?)?;   // arm, exactly like --record does
let live = ludion_engine::drive_hashes(&mut engine, commands)?; // play the session
engine.stop_recording()?;                                    // flush
let replayed = ludion_engine::replay_hashes_with(game(), &std::fs::read("run.lrp")?, root)?;
assert_eq!(live, replayed);                                  // the recording is the session

// Or read game state off the driven engine (called at every settled frame; Break stops early):
let mut end = ludion_engine::replay_with(
    game(), &std::fs::read("run.lrp")?, root,
    |_, _| Ok(std::ops::ControlFlow::Continue(())))?;
let score = end.world_mut().query::<(&Score,)>().next().map(|(s,)| s.0);
```

`drive_hashes` fails on any system panic (`L4007`). A recording marks the tick a system panicked on, so
its replay expects that panic and only that one (`L3050` if it no longer happens there).

Recordings embed the scene text, so an `.lrp` is self-contained and replays identically anywhere
(given the same game builder). A recording the game starts itself, from a system, is `ludion docs replays`. Worked example: `games/breakout/tests/replay.rs`; from a failing test to its frames: `ludion docs failing-run`.

## Quitting from a system

A system is handed `&mut World`, so it asks the host to stop as it asks for a district change: with a
resource honored at the frame boundary. `Shutdown::request()` serves a title screen's back binding, a
quit menu item, an end-of-demo timer.

```rust,ignore
use ludion::prelude::*;

/// The title screen's back binding: `Escape` ends the process.
fn quit_on_back(world: &mut World, _ctx: &SystemCtx) {
    let back = world.resource::<InputState>().unwrap().was_pressed(Key::Escape);
    if back {
        world.resource_mut::<Shutdown>().unwrap().request();
    }
}
```

The request is honored as the wire `engine.shutdown` is: after the current frame the host flushes
recordings, closes connections and its window, and exits 0. Calling it every frame requests one quit. Driving an `Engine` yourself with no host
(a test, `--replay-frames`) sets `Engine::shutdown_requested()` and nothing else, so a test can
assert on the quit. A quit in the same frame as a `SceneSwitch` wins, and since a quit mutates no
world state it writes no replay record: the recording ends at that frame, and so does the replay.

## Saving when the player closes the game

When a person or a lost device ends a hosted game, it gets one last tick, in which
`Shutdown::closing()` is true:

- **Yes:** the window's close button, Alt+F4, Ctrl-C (SIGTERM and SIGHUP too), Cmd+Q, the end of a Mac session, a render fault.
- **No:** the game's own quit, `engine.shutdown`, a `ludion dev` rebuild, `Embedded::stop`, the C interface.
- **Windows:** closing the console window or logging off does not save; closing the game window, Alt+F4 and Ctrl-C do.

```rust,ignore
fn save_on_close(world: &mut World, _ctx: &SystemCtx) {
    let closing = world.resource::<Shutdown>().is_some_and(Shutdown::closing);
    let playing = world.query::<(&Run,)>().next().is_some(); // the game's own test
    if closing && playing {
        world.resource_mut::<RunSave>().unwrap().suspend();
    }
}
```

Guard with "a run is being played": from a title screen, `suspend()` replaces the player's run (it is
kept as a `.bak` the game does not offer): without the guard, every close from the title adds one.

- A scene switch, a checkpoint load and a resume asked for in this tick are dropped, and no sound plays.
- A paused game steps once; a recording has ended by then. The host waits at most 5 s.
- There is no such tick after a system panic, during a replay or before the first tick. It does run
  after a command handler panicked.
- If the last tick itself panics, nothing is saved, the old run stays, `L4007` is printed, and the host
  still ends normally.

`Engine::closing_tick()` runs it in a test.

## Links in a project

A symlink or junction that leads out of the project is not followed: the file is refused where it is
opened, and the message names the link, not what is behind it. That holds for

- every file the project's content names, `ludion.toml` itself included: a game whose manifest is a
  link out does not start;
- a scene or other document you name on a command line by a path inside the project, an input script
  (`--script`), and a glTF or PNG you give to `import`. Every folder with a `ludion.toml` above the
  file counts, so a link to another project is a link out too;
- the files that `generate-map`, `generate-atlas`, `texture build`, `voxel`, `mesh apply` and `import`
  make, or compare with `--check`, and every save. None of these is written over a file that is itself
  a link either, wherever it leads.

These work as before: links that stay inside the project, a project reached through a link, and the
`.ludion/engine` link, which is for reading only (also that of a project nested in another). Not
checked are

- a path you type that is spelled outside the project, or a document in a folder with no `ludion.toml`
  above it. After a `cd` through a link some shells hand a program the real folder, and a document
  named from there counts as outside;
- the player's own files (saves, settings, recordings), and other files you name: pictures
  (`image-stats`, `lut`, `gen --image`), LUTs, budget and quality files and snapshots;
- where you send output: pictures and reports go where `--out` says, and `ludion test` writes its
  reports and blessed goldens where `target/` and `goldens/` lead.

One link to another project is followed for a path you type: when that project lies inside the engine
checkout that it links itself as `.ludion/engine`, its files are read.

To share art or other files with a folder outside, copy them in or import them with `[[import]]`; to
write there, give an `--out` outside the project. For a project you trust, `LUDION_FOLLOW_LINKS=1` in
your own environment follows such links, for reads and for the terrain store only, with one warning
per run; no file of a project can set it for the `ludion` program. A game started with `cargo run`
inside a project also takes variables the project's `.cargo/config.toml` sets; that program is the
project's own code anyway. Four readers follow no link out even with the variable: the side files of a
glTF import, the workflow and images of a `gen` recipe, the sources of an `[[import]]` table, and the
walk that packs an `export`. The first three do read files below the engine link.

What is skipped rather than refused:

- The walks that collect a game's data documents, the scenes with reflection probes and the maps of
  `map-drift` do not enter a link out, and say so. A link to a parent folder does not keep them from
  ending.
- A sound or music track refused for its link is silent with one warning, and is asked again once the
  link is gone.
- A terrain store (`.ludion/terrain`) behind a link out is not used, by an `export` neither: bakes are
  made again on each run, with a warning. A terrain recipe that lies outside the project keeps its
  bake in the project that was loaded.
- `ludion sync` refuses to cook textures into a store that is, or lies behind, a link, while a game
  still reads cooked textures through one. The store of reflection probes (`.ludion/cooked/probes`) is
  used through a link, for reading, writing and clearing out, which removes only files named like
  probe entries or their temporary files.

The check cannot see two things: a drive that cannot say where a file really is (some RAM disks),
and links a network server resolves itself.

What each command reads, writes, sends and runs is tabled in the engine checkout's `SECURITY.md`.

## Gotchas

- **`ludion replay` on the CLI is built-in-only** too; replay a recording of *your* game through
  `ludion_engine::replay_hashes_with(game(), bytes, root)`, handing it the same builder
  (`replay_with` for the driven engine; never mutate sim state in its observer).

## Next

- `ludion docs desktop-window` — the game window and the `launch` player host.
- `ludion docs verify-loop` — the `cargo test` verification loop.
- `ludion docs dev-loop` — the live reload loop.
- `ludion docs wire-protocol` — the raw JSON protocol.
- `ludion docs replays` — recording and playing back a player run from inside the game.
- `ludion docs post-processing` — the imaging chain.
- `ludion docs scene-transitions` — the other request a system leaves for the frame boundary, and restarting the scene.
