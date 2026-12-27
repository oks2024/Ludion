# Plan: Input actions — a data-driven action map, gestures, rebinding, glyphs, rumble

> **Waves 1a–4b shipped (Wave 3: the key set, W3a and W3b).**
> Driven by an external game's request 0021: a game that is played on keyboard and pad needs to name what
> the player means (`crouch`, `move`), bind it to several physical inputs, tell a tap from a hold from
> a double-tap, let the player rebind, show the right glyph and shake the pad. Game-facing doc:
> `ludion docs input`. Amends `Plan/phase-13-input.md`, which is closed: its out-of-scope list named
> remapping and rumble; the promotion of both is **accepted by the owner 2026-11-19** (see below).

## Design decisions

1. **The action layer is sim-side data.** The map is a `kind: input-actions` document: gesture times
   and named actions, each with a `kind` (`button`, `axis1`, `axis2`) and a list of bindings. The
   document types and the compiler live in `ludion-sim` (serde only, no YAML there); the engine loads
   the file (Wave 1b). Existing `Action` constants and every `InputState` read stay as they are, so
   a game that never loads a map sees no change.
2. **The `Actions` resource resolves once per tick**, from the `InputState` the driver has just
   updated, and games read it by `ActionName`. The driver resolves it when the world holds one
   (normative order, step 1); a world without one is untouched, so no `WorldHash`, trace, replay or
   golden moves.
3. **Gesture times are ticks, never `game_dt`.** The document states seconds; the compiler rounds half
   up at the tick rate, minimum one tick. A `GameClock` hold or slow motion never stretches a
   threshold. The defaults are `tap_max` 0.22 s, `hold` 0.35 s and `double_tap_window` 0.25 s.
4. **Gestures are per physical input**, so two actions can read one key by different rules. With `n`
   the ticks the input has been down (1 on the press tick): *press* fires on the down edge and is a
   level while down; *hold* fires on the tick `n == hold` and is a level until release; *tap* fires on
   release when no hold fired and `n <= tap_max`, immediately — or, when the same input also has a
   `double_tap` binding, after `double_tap_window` ticks unless a second press arrives (that press fires
   the `double_tap` and cancels the tap; its own release yields no new tap); *double_tap* fires on the
   second press and is a level while that press is held. A tap is an edge only. The expiry is checked
   before a down edge in the same tick: a press at `up + window` is too late.
5. **Trigger hysteresis is per binding.** A `trigger` binding carries `press` (default 0.5) and
   `release` (default 0.7 × `press`) and keeps its own state. The legacy `GamepadButton::*Trigger`
   stays at the fixed 0.5 with no hysteresis, so no recorded trace changes.
6. **One flat binding struct.** A binding is one struct of optional fields (`key`, `mouse`, `pad`,
   `trigger`, `wheel`, `stick`, `keys`, `key_pair`, `pad_pair`, `mouse_delta`) plus modifiers
   (`gesture`, `press`, `release`, `deadzone`, `scale`, `invert_x`, `invert_y`), not a tagged enum, so
   a compile error names the field. The request drew `mouse_delta` as a nested table; it is
   `mouse_delta: true` here so the modifiers sit on every binding the same way.
7. **Compile collects every error** (`L1630`–`L1635`), each with a JSON Pointer
   (`/actions/<name>/bindings/<i>/<field>`) and a fix. A duplicate is the same physical input and
   gesture in one `context`.
8. **Axes combine by first non-zero binding in binding order.** A stick goes through the radial
   deadzone (default 0.2), then `scale` and the inverts; a key cluster is the `move_vector` digital
   rule (1/√2 diagonals); `mouse_delta` is the tick's raw motion times `scale`.
9. **The full key set (shipped R14).** A new `Key` or `MouseButton` variant changes the `InputEvent`
   schema, which `replay_content_hash` covers, so every committed `.lrp` would fail `L3010` until
   re-recorded. Wave 1a therefore binds only today's keys and ships a guard test (a serialized script of
   every existing key and button against a checked-in literal, plus pinned names and order). R14 appended
   the whole keyboard (and `MouseButton::Back`/`Forward`) after `Alt`; the guard test is unchanged and
   a second literal pins the new tail.
10. **The gesture state is part of the resource, not the hash.** `Actions::state()` /
    `restore_state` carry it for a snapshot (Wave 1b), so a hold continues across a restore on the same
    tick.

11. **The map is an engine-owned singleton doc kind** (W1b). `Engine::builder().input_actions()` pushes
    `DocKind::new::<InputActionsDoc>("input-actions", singleton)` without setting `game_doc_kinds`
    (the `patterns()` shape), adds `validate_input_actions` and `carry_resource::<Actions>()`. A
    missing or doubled file is the existing `L1315`; compile errors are re-pathed to
    `input-actions/<doc key><pointer>`.
12. **Install and carry semantics.** `Actions` is installed beside `install_nav` after every world
    build, unless one is present. A scene load and an `engine.restore` get a fresh `Actions`; a scene
    switch and a checkpoint carry the departing one (carriers run before the install).
13. **The latch rule.** A fresh `Actions` latches, on its first `resolve`, every input at level with no
    down edge that tick (a trigger counts at `press`; wheel steps never latch). A latched input fires no
    edge, has no level or tap and no `held_ticks`; its release is silent and clears the latch. So a key
    held across a load or restore needs a fresh press and never fires a spurious gesture.
14. **Unknown names report `L4270` once each**, drained at the frame boundary into `Diagnostics`
    (key `input-actions/<name>`), with the nearest action names, or all of them when fewer than eight.
15. **Rebuild model (W2a).** `ActionMap` keeps its source `InputActionsDoc` and `TickRate`; `Actions`
    keeps the defaults and an `InputBindingsDoc` of overrides. Every mutation builds the effective doc
    (defaults, each overridden action's `bindings` replaced), recompiles it, and on success swaps the map
    in, keeping gesture state, this tick's outputs and reads for what is still tracked. On error nothing
    changes and the compile errors return. `overrides()` holds only actions that differ from the defaults.
16. **The latch generalises** (replaces decision 13's "first resolve"): an input with no gesture-state
    entry that is at level with no down edge this tick is latched; a trigger with no entry at or above
    `press` too. A layer's first resolve has no entries, so W1b is unchanged; an input newly tracked
    after a rebind is covered, so the key pressed to capture does not fire on the next tick.
    `restore_state` suppresses the latch for its next resolve.
17. **Capture** (`capture`, `capture_result`, `cancel_capture`, `resolve_conflict`): button actions only;
    resolved inside `resolve` after the gesture step. A cancel input wins; otherwise the first press edge
    of the slot's device class by `Ord` (keys, mouse buttons, pad buttons; a trigger button becomes
    `trigger: left|right`). `Index(i)` replaces binding `i` (`i == len` appends); `Keyboard`/`Pad`
    replace the first binding of that class or append; `keep_gesture` copies the replaced gesture.
18. **Conflict policy.** The same source and gesture on another button action in the same `context` is a
    `Conflict`, the candidate stays pending. `Swap` gives the other action the binding we replaced (or
    removes its binding if we appended); `Replace` removes it; `Keep` cancels. Both edits apply atomically,
    nothing may leave an action with no bindings (`L4275`), and a locked other action allows only `Keep`
    (`L4272`). An existing own binding is `Unchanged`.
19. **`locked` is enforced:** every direct edit, capture or override of a locked action is `L4272`.
20. **Lenient overrides.** `apply_overrides` replaces the current overrides and judges each action alone,
    returning warnings at `/actions/<name>`: `L4273` unknown, `L4272` locked, `L4274` does not compile
    (including against another override); that action keeps its defaults.
21. **`save()`** raises a one-shot flag read by `take_save_request()`; the sim layer writes nothing.
22. **`UiNav::from_actions`** reads the reserved `ui_prev`, `ui_next`, `ui_activate`, `ui_back` actions (`back` is the
    fourth edge flag; `from_input` binds it to `Escape`/`East`); a field whose action is undefined keeps
    `from_input`'s default.
23. **The overrides file (W2b).** `<save_root>/save/input-bindings.yaml`, `format: 1`, `kind: input-bindings`,
    body an `InputBindingsDoc`, canonical via `emit_doc`. It is read leniently: a missing file is no overrides;
    a bad envelope (`L1636`), bad YAML, a value of the wrong shape or a newer `format` is renamed to
    `input-bindings.yaml.bak.<hash>` and the defaults start with one `L4277`; a single bad action never
    resets the file, `apply_overrides` drops it (`L4273`/`L4274`) and applies the rest. A game always boots.
    It is written only on `Actions::save()`, at the frame boundary, crash-durably; a failure is a non-fatal
    `L4278` and the previous file stays.
24. **The host switch.** `persist_input_bindings()` (the `persist_profile`/`persist_settings` mold) gates both
    the read and the write, and needs `input_actions()`. Tests, replays and `--check-docs` leave it off; the
    facade's live boot chains it. Without it `save()` is consumed silently.
25. **At-start overrides.** With the switch on, the file is read at build into the engine's at-start overrides,
    applied to every **fresh** `Actions` (a build, a load); a carried one (a switch, a checkpoint)
    keeps its own. A snapshot carries the mid-session overrides (`input_bindings`, present only when they differ
    from the at-start ones) and the gesture state (`actions`), so `engine.restore` and a replay seek continue
    exactly; a run-save resume keeps the machine's own overrides (shipped R14). The apply warnings reach `boot_warnings` once, at build.
26. **Recording and replay.** A recording's `ReplayHeader` carries the at-start overrides as canonical text in
    the generic `save_docs` map (key `input-bindings`), omitted when empty. `save_docs` is outside
    `replay_content_hash` and the protocol schema hash, so no pinned artifact moves; it is the one header slot
    for per-machine save documents, which the settings wave reuses for settings-at-start. A replay installs the
    header's entry (or the defaults when absent) and never reads, writes or backs up the file, so a
    committed recording reproduces on any machine.
27. **Rumble is an outbox (W4).** `Rumble` is a plain resource the engine drains at the frame boundary to
    the window host's pad thread, the audio contract: never hashed, snapshotted, recorded or on the wire; a
    replay re-issues the requests by re-running the systems; headless and in the out-of-process viewer it is
    a silent no-op. The shared `RumbleCommand` lives in `ludion-core`, as `AudioMessage` does.
28. **Validation and mixing.** Motors clamp to 0..=1 and `duration` to 0..=2 s; a non-finite value is 0 and
    reports `L4279`; a zero duration or two zero motors is dropped. On the pad, overlapping effects take the
    maximum per motor and nothing plays longer than 2 s. `stop_all()` discards the tick's earlier plays.
29. **Intensity.** `Engine::set_rumble_intensity(0..=1)` scales every request and 0 drops every `Play`; a
    non-finite value is 1. Settings W3 binds the player setting to it.
30. **Backend.** gilrs force feedback on Windows (WGI), strong motor for `low`, weak for `high`. gilrs's
    macOS force feedback is a no-op stub, so macOS rumbles only through the Apple backend of decision 32
    and is silent without it.
31. **Stops.** Rumble stops when the window loses focus (the host sends `StopAll` itself, without the sim)
    and when the primary pad disconnects; with no primary pad commands are discarded.
32. **Apple backend (W4b).** Cargo feature `apple-rumble` on `ludion-window` and the `ludion` facade, off by
    default; module `ludion-window/src/apple_rumble.rs`, no new crate. It drives GameController haptics
    through `objc2` 0.6 (`objc2-game-controller`, `objc2-core-haptics`: generated from Apple's headers,
    the same objc2 family winit already pulls in, so no second objc2). `low` plays on
    `GCHapticsLocalityLeftHandle`, `high` on the right handle (Xbox, DualShock and DualSense put the heavy
    motor left, as XInput and gilrs do); a pad lacking either handle gets one `Default` engine playing
    `max(low, high)`. Each play is one 30 s continuous event at the motor's intensity, replayed at 25 s
    while the mix holds. Single pad: the first controller with haptics, acquired on the first non-zero
    mix, released on disconnect or any error (the mix then falls back to gilrs). On Windows the feature is
    inert: it compiles, the Apple backend is absent and gilrs plays as before, so
    `cargo clippy --all-features` stays green. No L-codes (the pad thread has no diagnostics sink).
    Deviations from the first reading of the API: `objc2-game-controller` 0.3.2 gates
    `createEngineWithLocality:` to iOS/tvOS/visionOS though Apple ships it on macOS 11+, so it is sent
    with `msg_send!`; the crate's `forbid(unsafe_code)` became `deny(unsafe_code)` with an `allow` in
    `apple_rumble.rs` only.
    *Amended 2026-12-26:* rumble plays on player one's controller, not the first one with haptics. A
    `gilrs` pad plays through `gilrs` only and a GameController pad through this backend only, with no
    fallback between them; a different controller releases the previous engines. The `objc2`,
    `objc2-foundation` and `objc2-game-controller` dependencies are no longer optional (pad input needs
    them); the feature adds `objc2-core-haptics`.
33. **The one platform cfg (owner condition).** `target_vendor = "apple"` (the Cargo target table for the
    objc2 deps, the `apple_rumble` module declaration and the gated `PadRumble` field and calls) is the
    single sanctioned platform site in `crates/`. A cargo feature alone cannot carry it: objc2
    `compile_error!`s off Apple, and `check.mjs` and `ci.yml` run `clippy --workspace --all-features` on
    Windows. Any other platform code needs a fresh owner ruling.
    *Amended 2026-12-26 (owner ruling):* the Apple site also covers pad input through GameController
    (`apple_pads` and the gates around it), on by default with no cargo feature.
34. **Three recorded events (W3a).** `gamepad_connected{family}`, `gamepad_disconnected` and
    `focus{gained}` are appended to `InputEvent`, never reordered. `InputState` folds them and the sim sees
    devices from recorded input only. The schema change moves `replay_content_hash` once (the round's
    batched re-record); the protocol schema hash stays, since the wire carries an input event as an untyped
    value. `InputState` is no `WorldHash` term, and every new field is skipped at its default, so a snapshot
    of a session with no device event is byte-identical.
35. **Family from the USB vendor id.** `0x045E` is `xbox`, `0x054C` `playstation`, `0x057E` `nintendo`;
    anything else, or no id, is `generic`. Product-id tables wait for a third-party pad mislabelled.
    *Amended 2026-12-26:* a pad read through GameController has no ids, so its family comes from the
    product category. There is no product-id table either way.
36. **Host emission.** The pad thread sends `gamepad_connected` for the start-of-session primary and for a
    plug that becomes primary; other pads send nothing. A primary unplug sends the releases for what it
    held, `gamepad_disconnected`, then the promoted pad's `gamepad_connected`. The shared window router
    sends both focus edges, a loss after its releases. The rumble stop on focus loss stays host-side.
37. **Connection reads.** `GamepadState::connected()` and `family()` (`Some` only while connected; the two
    are one stored `Option`). The sim synthesizes no release on a disconnect: the host sent them first.
38. **`last_device`.** The last selecting event wins. Keyboard and mouse: a key down (new or repeat), a
    mouse button down, a non-zero wheel, or a `mouse_motion` after which the tick's accumulated delta is
    longer than `MOUSE_DEVICE_THRESHOLD` (4.0 device counts, measured on raw motion, never on
    `mouse_move`). Gamepad: a button down (triggers too), a stick axis leaving its stick at or past
    `STICK_DEADZONE`, a trigger axis at or past `TRIGGER_THRESHOLD`, or `gamepad_connected`, which with
    the host's start-of-session event gives a session that starts with a pad its initial device. Releases
    select nothing; a disconnect turns `Gamepad` into `KeyboardMouse`. `device_changed()` compares with
    the tick's start, so a switch and back within one tick is no change.
39. **Focus.** `focused()` (default true) and `focus_changed()`. A loss's releases precede
    `focus{gained: false}` in the same tick.
40. **Device facts cross every rebuild.** `DeviceFacts { pad, last_device, focused }`, read and replaced by
    `InputState::devices()` / `set_devices()` (no change edge). A switch and a checkpoint carry the whole
    `InputState`; a session restore and a replay seek take the snapshot's. `scene.load` keeps the live
    facts over its fresh state, and a run-save resume keeps them over the save's (another session's). A
    replay boots from the header and never reads the frame-0 keyframe, so a recording armed on a session
    that has facts writes them as compact JSON to `save_docs["input-devices"]`, only when not the default
    (a default header stays byte-identical). A replay always installs that entry, or the default, after
    the header scene's load, so neither an earlier event nor an in-place playback's machine reaches it;
    a malformed entry is `L3010`. During in-window playback the live input keeps following the machine,
    and its facts are written back after the return scene loads.
41. **Prompt glyphs (W3b).** Names only, no engine atlas: a glyph name is a frame of the game's own
    atlas, and the example prints text labels. Keyboard names are `key.` plus the `Key` serde name in
    `snake_case` (`key.e`, `key.digit1`, `key.page_up`, `key.numpad_add`, `key.f12`) and are physical
    (QWERTY) positions. Mouse names are `mouse.` plus `left`, `right`, `middle`, `back` or `forward`; the
    wheel sources are `mouse.wheel_up`, `wheel_down`, `wheel_x` and `wheel_y`; `mouse_delta` is
    `mouse.move`. Pad names are `pad.<family>.<label>` (`xbox`, `playstation`, `nintendo`, `generic`).
    The face labels for South, East, West, North are `a`, `b`, `x`, `y` on Xbox; `cross`, `circle`,
    `square`, `triangle` on PlayStation; `b`, `a`, `y`, `x` on Nintendo; `south`, `east`, `west`, `north`
    generic. Every other label is family-independent: `lb`, `rb`, `lt`, `rt` (the trigger buttons and
    `trigger` bindings alike), `ls`, `rs`, `start`, `select`, `dpad_up|down|left|right`, and an analog
    `stick` is `left_stick` or `right_stick`. A composite is one glyph per physical input (`keys`: up,
    down, left, right; `key_pair`, `pad_pair`: negative, positive). `glyph_name(&BindingDoc,
    GamepadFamily)` names a single-input binding and is `None` for a composite or an invalid one.
    `Actions::glyphs(action, device)` yields `Glyph { name, gesture }` over the effective bindings read
    from `device`, in binding order, composites expanded; `gesture` is a button binding's (`press` when
    unset) and `None` for an axis binding. The pad family is the one the last `resolve` saw, else
    generic. `Actions::source(action) -> Option<Device>` is the device of the first binding in binding
    order that drove the tick's read: a button binding whose gesture fired, held or ended, or the axis
    binding whose non-zero value was taken; `None` when inactive.

## Waves

- **W1a — sim side (shipped):** `InputActionsDoc`, `ActionMap::compile`, `Actions`;
  gestures, trigger hysteresis, axes; the driver hook; `L1630`–`L1635`, `L4270`, `L4271`.
- **W1b — engine opt-in (shipped):** `Engine::builder().input_actions()`, an engine-owned
  doc-singleton kind registered like `patterns()`, install beside `install_nav`,
  `carry_resource::<Actions>()`, the latch rule, unknown names drained into `Diagnostics` as `L4270`,
  facade prelude, a runnable example. The snapshot field for `ActionState` moved to the owner rulings (below).
- **W2a — rebinding, sim side (shipped):** rebind/unbind/reset, capture with conflict resolution,
  `locked` enforcement, `InputBindingsDoc` with lenient `apply_overrides`, the `save()` flag,
  `UiNav::from_actions`; `L4272`–`L4276`. No file, no engine change.
- **W2b — persistence (shipped):** `persist_input_bindings()`, `<save_root>/save/input-bindings.yaml`
  (`kind: input-bindings`, loaded leniently through `open_envelope` + `backup_file` and `apply_overrides`),
  the save drain, `ReplayHeader.save_docs["input-bindings"]` (outside `replay_content_hash`), replay
  installing it and never reading or writing the file, the doc walk skipping `<save_root>/save`, the `rebind_menu` example; `L1636`, `L4277`, `L4278`.
- **W3 — the full key set (shipped R14):** the whole keyboard after `Alt` plus `Back`/`Forward`, the window
  keymap and mouse mapping for them, the editor maps.
- **W3a — devices and focus (shipped):** the three recorded events, `GamepadState::connected()`/`family()`,
  `last_device`/`device_changed`, `focused`/`focus_changed`, `DeviceFacts` across every rebuild and in a
  recording's header, both native hosts emitting (decisions 34–40).
- **W3b — glyphs (shipped):** `Actions::source`, `glyph_name`, `Actions::glyphs`, the `device_prompts`
  example (decision 41; accepted 2026-11-19).
- **W4 — rumble (shipped):** the outbox, the validator, the pad-thread mixer and the gilrs backend on Windows (decisions 27–31); macOS is silent without W4b.
- **W4b — Apple rumble backend (shipped):** the `apple-rumble` feature, GameController haptics on macOS (decisions 32–33).

## Status

**W1a**: the sim-side action layer, bindings limited to today's keys. The existing key
and button names and order are pinned, and a serialized script of every one is checked against a literal
written before any change, so `replay_content_hash` stays put. `Actions` is tested at every gesture
boundary, trigger hysteresis, axes, every compile error with its pointer, a two-run `SimDriver`
comparison and a mid-hold state round trip. No pinned artifact moved.

**W1b**: the engine loads the map. `input_actions()` registers the singleton kind, its validator and the
carrier; `Actions` is installed after every build, carried across a switch and a checkpoint, fresh on a
load and a restore, with the latch rule making a held input need a fresh press there. Tests cover a pad
tap and hold, the keyboard route, a bad document's `L1632` at its re-pathed pointer, `L1315`, one
`L4270`, the restore latch, a hold carried across a switch, and a 1/2/8-thread hash trace. No snapshot,
schema, replay or golden moved.

**W2a**: rebinding is sim-side and in-memory. Tests (`ludion-sim/tests/rebind.rs`) cover round trips
with minimal overrides, an invalid rebind leaving the map unchanged, every locked refusal, capture (pad,
keyboard with a held key and the latch, Escape, a trigger, two presses by `Ord`), conflicts (Swap, Replace,
the last-binding refusal, Keep, a locked other action), lenient overrides, the save flag and a scripted
capture-and-swap that replays identically; `UiNav::from_actions` has a doctest and a unit test. No
`WorldHash`, trace, replay, golden or schema moved.

**W2b**: the overrides persist. `persist_input_bindings()` reads the lenient file at build and writes it
on `Actions::save()`; recordings carry the at-start overrides in `ReplayHeader.save_docs` and a replay
installs them from there. Tests cover save and reload, a lenient boot (`L4273`, `L4274`), a malformed file
backed up (`L4277`), the switch off (file neither read nor written), header-wins replay on a machine whose
file differs or is absent, no `save_docs` key without overrides, a restore reverting to the at-start
overrides, and the `replay_content_hash` and protocol schema hash staying put. The `rebind_menu` example
plays a rebind across two boots. No `WorldHash`, trace, replay, golden or schema moved.

**W4**: rumble. `Rumble`/`RumbleEffect` (`ludion-engine`), `RumbleCommand` (`ludion-core`), the drain to the
facade's pad thread, a pure per-motor mixer in `ludion-window` and the gilrs backend, `L4279`, the
`rumble` example and `docs input` §Rumble. Tests cover delivery, clamping and `L4279`, `stop_all`,
intensity, no sender, restore and rebuild leaving an empty outbox, and an identical `WorldHash` trace with
and without the playing system; the mixer is unit-tested. The pad thread polls every 8 ms while a primary
pad is connected and every 100 ms otherwise. No `WorldHash`, trace, replay, golden or schema moved.
**Owed:** rumble felt on a real pad on the Windows box.

**W4b**: the Apple backend. `PadRumble` (`rumble.rs`) now owns the output side of the pad thread (the gilrs
effect moved there unchanged) and prefers `apple_rumble::AppleRumble` when the feature is on; a declined
play falls back to gilrs. Pure tests cover the handle mapping, the single-engine max and the 25 s refresh;
a headless test shows no controller declines and release is a no-op. No `WorldHash`, trace, replay, golden
or schema moved. **Owed:** a real pad felt on the M4 with `--features apple-rumble` (both grips, the 2 s
cap, the focus-loss stop, the unplug stop), gilrs input still arriving with the backend active, and a
Windows `clippy --workspace --all-features` run to prove the feature inert there.

**Apple pad input (2026-12-26):** macOS reads pads through GameController, with `gilrs` for the pads it
does not own, and rumble follows player one's controller (decisions 32–33, amended). Headless tests
cover the reading-to-sample rules, held-back pads, the focus baseline and a controller without haptics.
Hand-checked on macOS by USB with an Xbox Series pad: buttons, d-pad, triggers and sticks at full range;
plugged in before and after start; one disconnect and one connect on unplug and replug, no `L2014`; a held
stick back at zero on unplug; no press fired on return to the window, and one press after a return works.
**Rumble finding:** that pad does not shake by USB on macOS, though every call succeeds; a stand-alone Core
Haptics program (3 s at full intensity, window in front) does not shake it either. Whether the connection
or that pad's motors is the cause is open. **Open finding:** later the same pad, replugged, stayed listed
but sent no input to any program, the system's own Xbox button action included; cause unknown.
**Owed** hand checks on macOS: that finding, after a reboot; input and rumble by Bluetooth; a button held
across a return to the window stays silent until released, then several presses in a row all arrive (one
run logged one press where three were asked for); CPU of an idle game with the pad connected against
without. If at hand: a PlayStation or Switch pad (family, face button positions) and a pad GameController
does not own.

**R13:** `UiNav.back` ships (`Escape`/`East`, `ui_back`); no pinned artifact moved.

**R14:** `SnapshotDoc` gains `actions` (the `Actions` gesture state, omitted when idle), `input_bindings` (canonical
`kind: input-bindings` text, present only when the overrides differ from the at-start ones) and `settings`
(see `Plan/settings.md`), filled by `capture()` and never in a checkpoint slot. `engine.restore` and a replay seek
install them (a hold keeps going, a mid-session rebind survives; an uncontinuable state is reported `L4271` and
the layer stays fresh); a run-save resume (`RestoreMode::Resume`) keeps the machine's overrides and clears
gestures with the held input. No `WorldHash` term: the state is a resource (decision 10) and any divergence
reaches the hash through the components systems write next tick. `Key` gains 48 keys and `MouseButton` `Back`/`Forward`,
appended; the window host and the editor viewer map them. `replay_content_hash`, the snapshot schema and the
protocol schema hash move; the corpus re-record is owed to the round's final wave.

**W3a**: devices and focus. Tests: `ludion-sim/tests/devices.rs` (each select rule both ways, the motion
threshold, the one-tick edges, connect and disconnect, focus, the pinned wire forms, the byte-identical
default state, `DeviceFacts`, a 1/2/8-thread hash trace); `ludion-window` (the vendor table, the unplug
order with and without a promotion, both focus edges); engine `held_input` (load, switch, session restore;
a recording armed after device events replays hash for hash, a default one writes no header entry, a
malformed entry is `L3010`), `input_bindings` (a run-save resume keeps the machine's facts) and
`replay_playback` (a run recorded with a pad on, played on a machine with another; the machine's facts come
back). `replay_content_hash` moves, so the committed replays refuse with `L3010` until the round's final
subtask re-records them; the protocol schema hash, every golden and the component schema stay.

**W3b**: prompt glyphs. `ludion-sim/src/glyphs.rs`, `Actions::source` and `Actions::glyphs`, the facade
re-exports, `docs input` §Prompt glyphs and the `device_prompts` example. Tests
(`ludion-sim/tests/glyphs.rs`): every pad button in every family against a literal table, every key
against its serde name, the mouse, wheel, trigger and stick names, `None` for composites and invalid
bindings, binding order, device filtering, expansion and gestures, the family following connect and
disconnect, a rebind and loaded overrides showing at once, an unknown name reported once, `source` over
press, release, tap, hold, binding order and axes, and a 1/2/8-thread hash trace; `glyph_name` and
`Actions::glyphs` have doctests. No pinned artifact moved: no event, snapshot, component or wire change.

## Owner rulings (2026-11-19)

- Accepted. **Glyphs are names only** (no engine atlas), and keyboard names are physical QWERTY positions
  (layout labels stay out of scope, below).

- Shipped (W4b). **A macOS rumble backend** (GameController / CHHaptics) behind the `apple-rumble` cargo feature.
- Accepted. **The 8 ms pad poll.** A rumble command waits at most one poll, so the thread wakes every 8 ms while a
  primary pad is connected and every 100 ms without one. A pad event channel would remove the polling.

- Shipped (R13). **`UiNav.back` (breaking).** `UiNav` is built by struct literal in games and docs, so a new field breaks
  every one. `from_actions` reads `ui_back` into it.
- Shipped (R14). **Overrides in snapshot keyframes.** Mid-session overrides are a `SnapshotDoc` field, which moves
  `snapshot_schema()`, like `ActionState`.

- Shipped (R14). **A snapshot field for `ActionState`** (exact mid-gesture continuation across `engine.restore`, a
  replay seek and a bisect keyframe). A new `SnapshotDoc` field changes `snapshot_schema()`, which
  `replay_content_hash` covers. A load and a run-save resume still install a fresh `Actions` under the latch rule.
- Shipped (R14). **One corpus re-record** for the full key set: new `Key`/`MouseButton` variants move `replay_content_hash`, so every committed replay is re-recorded once, last, after the schema snapshot.
- Accepted. **Promote remapping and rumble out of `Plan/phase-13-input.md`'s out-of-scope list** (request
  amendments 1–2). Wave 1a builds none of rebinding or rumble; it is the sim side they stand on.
- Accepted. **Sensitivity and invert are binding modifiers** (`scale`, `invert_x`, `invert_y`), so they persist
  with a player's rebinds in W2.
- Accepted. **A tap on an input that also has a `double_tap` binding is deferred** by `double_tap_window`. The
  cost is that latency; the alternative (fire at once, then double-tap) cannot cancel the tap.
- Accepted. **Legacy `GamepadButton::*Trigger` keeps the fixed 0.5 with no hysteresis**; hysteresis is per
  binding only, so no replay moves.
- Accepted. **`locked: true`** is parsed now and enforced by W2's rebinder.
- Accepted. **Axis combination: first non-zero binding in binding order.** Summing or taking the largest
  magnitude are the alternatives.
- Shipped. **The macOS soft confine moves at the system pointer's speed** (an external game's request):
  the mouse stays associated, the OS moves the pointer, the host warps it back only at an edge; device
  motion only predicts a crossing. Windows keeps the OS confine.

## Explicitly out of scope (triggers recorded)

- **`stick_dir` button bindings** (a stick direction as a button) — trigger: a game that wants menu or
  dodge input from a stick flick.
- **Per-binding gesture thresholds** — trigger: a game needing a different hold time for one action.
- **Live `asset.reload` of the map** — `Actions` compiles at world build and is not rebuilt by a
  reload; trigger: tuning an action map in the editor.
- **Keys beyond today's set in bindings** — shipped (R14).
- **Keyboard-layout labels** (what the key at a physical position says on this layout) — deferred; the
  docs state the limitation. Trigger: glyphs for non-QWERTY players.
- **The editor viewer and the iOS host emitting connect, disconnect and focus** — trigger: a game played
  through the editor viewer or on iOS that pauses on unplug or focus loss.
- **Gyro** and **multiple pads** — triggers as in `Plan/phase-13-input.md`.
- **The editor's `keymap.ts` forwarding of the new keys** — shipped (R14); a hand mirror.
