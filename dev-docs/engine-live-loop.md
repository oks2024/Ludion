---
description: The live seam: run_live's loop, the frame-boundary drains, the diagnostics channel, egress
---

# The live seam, the frame-boundary drains, and egress

**Scope:** `live.rs`, `egress.rs` and `diagnostics.rs` — how the `Engine` runs on one thread, what
drains at a frame boundary, and what leaves the sim thread for a transport. The `Engine` itself, its
`dispatch.rs` parity gate and the crate's other rules are `ludion devdocs ludion-engine`; what a
transport does with an egress message — lane capacities, latest-wins staging, encoding — is
`ludion devdocs frame-streaming`; the WS host that supplies the channels is
`ludion devdocs ludion-server`; the recorder the drain feeds is `ludion devdocs engine-replay`.

## Layout

- `crates/ludion-engine/src/live.rs` — `StampedCommand` + reply channel, `run_live` (drain, tick, `emit_egress`, park), `shutdown_channel`.
- `crates/ludion-engine/src/egress.rs` — `Egress`/`EgressFrame`/`EgressEvent`, `event_channel`. Read its module doc first: it explains the fan-out-addressed-vs-fully-addressed split and the latest-wins-at-source contract in full.
- `crates/ludion-engine/src/diagnostics.rs` — the channel a *game system* reports through: it calls `diagnostics::report(world, code, key, message)` (or `report_full(world, key, diagnostic)` with a whole `Diagnostic`) on the `Diagnostics` world resource, whose queue holds `Diagnostic`s — no system pushes an `Event`, and no system prints.

## Dataflow

**`live.rs` is the threading model's engine half.** A transport builds a `StampedCommand::new(cmd)`
pair, pushes the command into the intake channel, and blocks on the returned one-shot receiver.
`run_live(engine, intake, shutdown, egress)` loops:

1. **drain** every pending command through `execute`, replying on each command's capacity-1 channel —
   the send never blocks and a dropped receiver is ignored, so the sim loop can never stall on a slow
   client. A paused engine still drains and answers.
2. **tick** at most once via `advance_live`, when the run-state allows and the wall clock says a
   fixed-rate tick is due (rate scaled by `speed`). A speed change from any source (`sim.set_speed`,
   `engine.restore`, `scene.load`) first re-bases the deadline, ahead of the paused check. If the loop falls more than a period behind it
   *resets the baseline* rather than firing catch-up bursts — live view paces by the clock,
   deterministic verification uses lockstep.
3. **emit** — only when a transport supplied an `egress` sender.
4. **park** on `select!` until the next command, shutdown, or tick deadline. Never a busy-spin.

**One ending.** However the loop stops, `run_live` settles the `StopReason` (the first given
stays), stops the recording, gives `Person` and `LostDevice` one `Engine::closing_tick` (after the
recording, so no replay holds it), publishes the recording's result to
`ShutdownSignal::wait_outcome`, and drops the engine. A game's own quit and `engine.shutdown` are
`Other`.

**Rendering for `frames` subscribers is a pure read of the world**, so an attached viewer cannot
perturb determinism — the property `ludion-server`'s `tests/phase4.rs` replay criterion actually
proves. It happens only when the world may have changed; the dirty-flag and latest-wins staging
rules belong to `ludion devdocs frame-streaming`. One latch is engine-side: a missing GPU adapter
(`L2003`), a lost device (`L2011`), a stalled GPU (`L2013`) or a dead window surface (`L2007`)
**latches** `gpu_unavailable` until a *new* `frames` subscription opens (via `Subscriptions::frames_opened`'s epoch counter), so
an adapterless host does not re-request the adapter every pass; a new subscription also clears
the logged-error latch, so a reconnecting client is told why the stream is dead. The last three
(`ludion_renderer::ends_rendering`) are also reported once to an armed host (`Engine::arm_render_fault_notify`), which ends a windowed or
headless game; the sim never ends itself (`Engine::queue_render_fault` is the test seam that raises
one). Every failure but a missing adapter becomes a deduplicated error-level `Event::Log` on the
`log` channel — the event is logged once per distinct failure text, reset by a success or a
*different* failure — so a frozen frame stream says why instead of going quiet. The same failure
reaches stderr through the latch below, so one that comes and goes prints once. The engine prints a
fatal fault on every host, before it tells an armed one; no host prints it again. The presenter
keeps its own last error, cleared when a packet carries a new `world` count.

**A panicking game system auto-pauses instead of killing the host** (`L4007`). `ludion-ecs` owns the
unwind boundary that leaves a `SystemPanic` resource in the world; this crate owns the drain, and its
**ordering is the load-bearing part**. `drain_system_panic` is the *first* thing
`advance_live`/`advance_observed` do after a tick: it takes the resource, renders `L4007` (system,
`file:line:column`, frame, payload), pushes an `Error` `log` event, stores it for
`take_system_panic`, and pauses the driver — then **skips the other frame-boundary drains
deliberately**, because those read a world the panic left half-written, `drain_scene_switch` would
rebuild it outright, and the recorder would keyframe it. The world is left as the panic left it,
because that shape is the evidence (what the engine can build again is the exception, below). What
systems had already reported goes out ahead of the panic,
since it is the likely cause; nothing else is read from the world. Four discovery paths, one report:
`sim.step` answers with the diagnostic rather than an Ack (`take_system_panic` is single-taker, so a
later step never re-reports a stale panic), a `log` subscriber gets the event, stderr gets the line,
and the frame stamp stops advancing. Everything that does not tick still answers. `engine.describe`
keeps the panic in `run.panic`, apart from the taken one, until `sim.resume` or a rebuild of the world
(a load, a restore, a level switch, a checkpoint restore).

The exception is state the engine can build again, which `reset_on_unwind` or the system's own cleanup
drops on the way out: the navigation grids in `nav_update` and the cover places in `cover_update`, both
built again by the next tick, and above all physics. A panic in a physics system removes the
`PhysicsWorld`, and the next tick builds one from the components. Meanwhile `engine.snapshot` and
`checkpoint.capture` omit the solver, silently. What a game asked to write or delete on that tick is dropped
(`drop_requests_of_panicked_tick`, `L4211`); restores and switches stay queued and are served after the next
tick, from the rebuilt solver. A request that writes or deletes belongs there too (`take_write_requests`). What stays queued is marked, and
`drop_writes_beside_kept_restore` drops the next tick's writes before the drains that serve it.

Only `run_live` prints the panic, and not while a replay plays in place (a recorded panic is no
failure; an unexpected one ends the playback as `L1405`, which quotes it). Code that drives ticks
itself takes the panic (`take_system_panic`, or the `Err` of `sim.step`) and returns or prints it,
once.

**One way out for a diagnostic.** The engine's runtime reports go through `Engine::announce` (stderr,
`log` event, session list); a fault that repeats by itself (a panic, a render failure) goes through
`announce_fault`, which puts a stderr latch in front, keyed on the text without a panic's frame
number. It holds two sets of 64: render failures, past which it says once that no more are shown,
and panics with fatal render faults, which a full set still prints. `Engine::reported_diagnostics`
reads the list: the first 256 distinct diagnostics, each with a number that never restarts and a
`times` count; `omitted() > 0` means later ones are not shown. List and latch are cleared when a
world is loaded or restored (`scene.load`, `engine.restore`, a run-save resume, a playback's start and
return), and kept across a scene switch or restart, a checkpoint restore and `sequence.seek`. After a
playback's return load, its failure's cause and a return scene that did not load are listed again.

**A panicking command handler answers `L4016` and the loop keeps serving.** `reply()` wraps `engine.execute` in
`catch_unwind`; the same policy as `L4007` applies, via `Engine::command_panicked`: `run.panic` reports it, the driver
pauses, the world stays as the panic left it, the command is not recorded, and the stashed `pending_doc_reload` is
dropped so it cannot be recorded against the next command. The panic location is on the host's stderr (the ECS hook only
swallows panics inside a system). The speed is set back to the one from before the command (`BeforeCommand`), since a
handler that rebuilt the world before it panicked left a new driver, and whether the game was running before decides if
the next load runs. A panic *outside* both boundaries ends the sim thread; the hosts report it as `L4017` and exit
non-zero (`ludion-server`'s teardown, `Embedded::stop`).

**Egress** is `live`'s outbound mirror: two `crossbeam_channel`s a transport hands to `run_live`. Each
pass, `emit_egress` drains `Engine::take_events()` into one `EgressEvent` per open subscriber on its
`Channel`, stamped with that subscription's own monotonic `Seq` — `event_channel` is the total,
wildcard-free `Event` → `Channel` mapping, so a new event variant forces a routing decision the same
way a new `Command` forces a dispatch handler — then renders **at most one** `EgressFrame`: raw RGBA
plus the list of `frames` subscribers it should reach, never encoded here (encoding happens in the
server). The two lanes' capacities and what happens to a message next are
`ludion devdocs frame-streaming`.

## Rules

- **The `live` seam is tokio-free by construction:** two `crossbeam_channel`s — a multi-producer
  intake of `StampedCommand`s and a capacity-1 one-shot reply per command. That is the entire surface
  `ludion-server` needs.
- **A diagnostic's latch is `(code, key)`, once per session**, so a check running every tick prints
  one line while one code still prints once per offender (`key` = a doc name, a scene name, or an
  entity's `offender_key`).
- **Diagnostics are drained in `drain_frame_boundary`**, after the system-panic drain and before
  `drain_scene_switch`: each report becomes one `Event::Log` built by `LogEvent::from_diagnostic` (the
  severity's level, `message` the `Display` rendering, the whole diagnostic in `LogEvent.diagnostic`)
  **and** one `console::error_line` of the same `Display`, so a host with no client still sees it.
- **A diagnostic is never hashed, never serialized** — outside the component registry, so it reaches
  neither `WorldHash` nor a snapshot; reporting cannot move a replay.
- **The latch travels, the queue does not:** `carry_diagnostics` takes it before the driver swap and
  `install_diagnostics` hands it to the replacing world, so a gate crossing stays quiet.

## Gotchas

- `stream.subscribe`/`unsubscribe` manage only the subscription *table* (ids, channel, mode, seq
  counters) — the engine emits `Egress` messages on an optional channel a transport supplies, but
  turning those into wire bytes and fanning them out to connections is entirely `ludion-server`'s
  job (`delivery.rs`); the engine itself never touches a socket. Calling `run_live` with `egress:
  None` (as `dispatch`-only callers and most tests do) means subscriptions open in the table but
  nothing ever renders or is emitted for them.
- `latest_wins` is the only subscribe mode, so the subscription table never opens a subscription
  nothing could deliver to.

## Verify

```
cargo test -p ludion-engine                      # dispatch, extract, transitions — the drains included
cargo test -p ludion-server --test phase4        # an attached viewer cannot perturb a replay
cargo clippy -p ludion-engine -- -D warnings     # the determinism denylist, `run_live` its one exception
```
