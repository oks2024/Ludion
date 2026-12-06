# Plan: Sequencer — `kind: sequence`, keyed tracks, skip

> **Waves 1–3b, W4a and W4b mechanized — the document, `sequences::play`, seven tracks (transform and the audio voices, `music_crossfade` and `duck` keys included), skip, `holds_gameplay`, `wait: line_end`/`release`, the per-entity clock domain (`SequenceBound`), the camera-zone override, the built-in schedule seat, `ludion render --sequence`, `sequence_trace` and the `sequence-beat` gallery scene ship (its goldens blessed on both pinned machines); the wire is laid out below.**
> Driven by an external game's request 0025 (sequencer / timeline). Game-facing doc: `ludion docs sequences`.

## Design decisions

1. **Opt-in, not builtin.** `Engine::builder().sequences()` registers `kind: sequence` with
   `doc_kind_engine_owned::<SequenceDoc>`, one `validate_docs` pass, the components `SequencePlayer` and
   `SequenceBinding` through the builder's `components` closure, and installs an empty `SequenceEvents` at every world
   build. Nothing is builtin, so `component_schemas.json`, the protocol schema, goldens, replays and every existing
   `WorldHash` are untouched; a game that opts in and never plays hashes as if it had not.
2. **Scheduling.** Amended by decision 37: the engine seats `sequence_update` itself. Before, the game placed the
   update before `dialogue_update`, so a `play` from a game system above it started that tick. Now a
   `play`/`skip`/`cancel`/`release` from any game system lands at the next tick's update. A dialogue key still starts
   the same tick, because the seat stays above every game system, `dialogue_update` included.
3. **Keyed by path.** The document is keyed by its content-root path (the `PatternPlayer.pattern` rule); the request's
   `name:` is dropped.
4. **API marks, the system does.** `sequences::play(world, key, &[(role, entity)]) -> Result<SequenceHandle, Diagnostic>`
   spawns one `SequencePlayer` (`Pending`) and one `SequenceBinding` per pair; `skip` and `cancel` set a flag. This
   differs from the request's `SequencePlayer::new(..).bind(..)` because a list of entity refs is refused (`L1392`).
   `sequence_update` stamps `started` from the clock on its first run and applies the keys at 0 that tick.
5. **Evaluation.** Playhead = `now − started`, `now` = `ctx.game_frame` (`clock: game`, default) or `ctx.frame`
   (`clock: sim`), the clock copied into the player at start. Every key with `applied_through < at <= playhead` applies
   (`applied_through: Option<u32>`). A held clock re-applies nothing; under a time scale keys apply the tick the floor
   frame crosses them. Order per player: track (camera, animation, ui, audio, dialogue, event), then `at`, then
   document order; players in ascending `EntityId`, so a later player's write to the same component wins.
6. **Completion.** On the tick `playhead >= length_ticks` (a sequence started on F ends `Completed` on F+L; keys at
   `at == L` apply that tick) `Ended { Completed }` is emitted and the player and its bindings are despawned; the handle
   is valid until it ends (the `LineHandle` rule).
7. **Camera track.** A key has exactly one of `rig: <RigConfig map>` (inline; no rig doc kind exists) or
   `restore: true`, plus `snap: bool` (default false). A rig key with no saved rig saves the role's current
   `CameraRig.rig` into its `SequenceBinding.saved_rig`; `restore` writes it back and clears it (decision 35).
8. **Skip.** `sequences::skip -> bool` is `false` when not live or the doc says `skippable: false` (default `true`:
   whether "seen once" is a game rule). At the next update, the **last** camera, animation and ui key of each role, if
   not yet applied, applies in end form (camera: write, then `snap_rig` for every camera role touched; animation: hard
   cut at the game frame; ui: the tween written with every `once` track's `duration` 0 and `start` = now). Unplayed
   `play`/`duck` and dialogue keys are dropped, the last pending `music_crossfade` applies (decision 33), the lines it said are interrupted (found by `DialogueLine.seq`), unfired
   `on_skip: fire` events (default) fire in order and `drop` ones do not. Then `Ended { Skipped }`. A beat's state
   outcome never depends on whether it was watched.
9. **Cancel.** `sequences::cancel -> bool`: no end state, lines interrupted, `Ended { Cancelled }`. A document unloaded
   mid-play cancels the same way (`L4353`).
10. **Events.** `SequenceEvents`, rewritten every run: `KeyApplied { handle, track, at }` (the W1 trace; a skip emits
    it for each end form), `Fired { handle, name }`, `Ended { handle, end }`, with `fired(handle, name)` and
    `ended(handle)`.
11. **Later waves own their fields.** Preview and wire are unknown
    fields today (`L1120`), never silently ignored. Holds and waits shipped in W2a (decisions 13–18).
12. **UI `start`.** A ui key's track `start` is a frame offset after the key applies, on the track's own clock
    (`real` → `ctx.frame`, `game` → `ctx.game_frame`).
13. **`holds_gameplay: bool`** (default false) on `SequenceDoc`. While the player is live (Pending or Playing, waiting
    included) `sequence_update` calls `GameClock::hold()` once at its end, except on the tick the player ends. It
    implies `clock: sim`, since a held game clock would never advance the playhead; an explicit `clock: game` with it
    is `L1734`. `SequenceDoc.clock` is an `Option`; `effective_clock()` resolves it.
14. **Waits.** `DialogueKey.wait: line_end` and `EventKey.wait: release` (one-variant enums, so a wrong wait on a track
    is a serde error). Two wait keys at the same `at`, across both tracks, are `L1735`: one pending wait per player.
15. **Playhead with waits.** `playhead = now − started − waited`. A pending wait clears when its dialogue line no
    longer exists (`DialogueLine.seq`) or when `released` is set (consumed); while it holds, nothing applies and the
    player cannot complete, even at `at == length_ticks`. On clear, `waited = elapsed − wait.at` and later keys apply
    from the next clock frame. The playhead is clamped to the earliest due wait key before any track applies. Keys at
    the wait's own `at` in every track apply that tick. A refused `say` (`L4353`) sets no wait.
16. **`sequences::release(world, handle) -> bool`**: `false` when not live; otherwise sets one latch (not a counter)
    that clears the current `wait: release` or the next one reached, so an early release cannot stall the beat.
17. **Skip and cancel ignore waits.** Skip still applies every end form and fires every `on_skip: fire` event; the hold
    ends with the player.
18. **`sequences::holding(world) -> bool`** mirrors `dialogue::holding`: a live `holds_gameplay` sequence is holding
    the clock.
19. **`SequenceBound { player: EntityId, bound_sim: FrameIndex, bound_game: u64 }`**: `bound_game` is the gameplay
    instant in Q16, because `GameTime` has no serde. Its derives and `schemars(with = EntityRefSchema)` mirror
    `SequenceBinding`. It is registered in `sequences()` beside `SequencePlayer`. Its instant is
    `bound_game + (sim − bound_sim)·Q16`.
20. **Bind.** On the Pending→Playing tick of a `holds_gameplay` player, `sequence_update` binds every role entity
    that is alive, plus each of its descendants. A descendant is any entity whose `Parent` chain
    (`hierarchy::parent_of`, walked up) reaches a role entity. The binding stamps `bound_sim = ctx.frame` and
    `bound_game = ctx.game_instant.as_q16()`. An entity that is already bound keeps its binding. A descendant spawned
    later is not bound. A non-holding player never binds.
21. **The readers take the entity clock.** `sequences::entity_clock(world, id, ctx) -> EntityClock { instant:
    GameTime, frame: FrameIndex, dt: f32, scale: f32, advanced: bool }`:
    - bound: the instant above, `frame` its floor, `dt = ctx.dt`, `scale = 1.0`, `advanced = true`;
    - unbound: exactly `ctx.game_instant/game_frame/game_dt/game_scale()/game_advanced()`.
    Extract's three leaves (`held_for`, `prefab_part_poses`, `flipbook_frame_name`) use
    `rebased_instant(world, id, game_now)`, which recovers the sim instant from `GameClock::excluded_q16`. The
    sequence's own animation key stamps `crossfade` at the role's `entity_clock(..).frame`.
22. **Release.** At the **start** of `sequence_update`, before any player steps, each `SequenceBound` whose `player`
    is no longer a live `holds_gameplay` player is handled in one of two ways:
    - If another live holding player binds the entity (as a role, or through a role ancestor), its `player` is
      re-pointed to that player, with the stamps unchanged.
    - Otherwise it is released. `lead = round((instant − ctx.game_instant)/Q16)` whole frames. Every gameplay stamp
      whose reader takes the entity clock shifts back by `lead` (`saturating_sub`): `Animation.{started,
      from_started, fade_started}` and `{anchor, from_anchor}.{started, frame}`; `AnimationLayers.layers[].{started,
      changed}`; `BlendClock.{started, reset}` and `layers[].started`; `CameraRig.state.blend.started`. Then the
      component is removed.
    Pre-bind stamps shift too: a clip started before the bind would otherwise jump by the lead. Stamps whose readers
    use the global clock (`AnimGraphState.entered`, `ParticleEmitter`, `PatternPlayer`) do not shift. The lead is
    whole when no time scale was active around the bind; otherwise the actor can step by less than one frame. Stamps
    are unsigned, so a stamp younger than the lead saturates at frame 0.
23. **The opt-out is engine-owned and scoped:** there is no per-component flag, and `ctx.game_*` never changes. A
    game system that writes a bound actor's `Animation` during the hold stamps it from `entity_clock(..).frame`.
24. **Out of the domain:** particles, volleys, patterns, ai and anything else not in decision 22's list follow the
    global clock. A checkpoint restore mid-bind rebases the global clock but not `bound_*`; this is a known limit.
25. **The transform key** (`tracks.transform`): `{ at, role, to | path, orient?, over?, ease? }`. Exactly one of `to`
    (`{ anchor?, offset, yaw_deg? }`) and `path` (`L1730` otherwise); `orient` (default `none`) only with `path`; the
    `anchor` is a declared role (`L1731`); `at + over <= length_ticks` so every span ends by `Completed`. `ease` is
    the existing `UiEase` (no second enum, Pillar 6).
26. **Target pose and frames.** `to` is a world pose: with an anchor, `A.t + rotate(A.r, offset)` and `A.r · Ry(yaw)`
    from the anchor's world pose; without, `offset` and `Ry(yaw)`. `yaw_deg` absent never writes the rotation.
    **The target is computed once, when the key applies**: a moving anchor is not tracked, so the span is closed form.
    A `path` span follows `PathFollower`'s convention: points are in the role's parent frame, `orient` writes
    `Transform.rotation`, `s = ease(u) · length`.
27. **Span state** lives in `SequencePlayer.spans` (hashed, snapshotted, skipped when empty so no existing hash
    moves): `{ role, at, over, ease, motion }`, self-contained so a document reload cannot re-point it. A key on a role
    that has a live span first writes that span's value at the playhead, then replaces it, so the new span starts
    from the exact current pose.
28. **Evaluation** sits between camera and animation: due keys apply in document order, then every live span is
    written at `u = clamp((playhead − at) / over)` (`over: 0` is `u = 1`), `e = ease(u)`, and the ended ones drop.
    `u >= 1` writes the exact end values, never `from + (to − from)·1`. Rotation is a shortest-path `slerp` of the
    world quaternions. A wait's early return writes nothing; the last write holds; cancel leaves the pose.
29. **Skip** writes every live span's end, then each role's last pending transform key takes its end form (the same
    code as a span at `u = 1`), so a skipped beat ends bit-identically to a watched one.
30. **Kinematic only, scale never written.** A role with a `kinematic` body moves by its `Transform` (the
    `path_follow` convention); a dynamic body is the solver's. A role under a `Parent` gets its local pose from the
    world target (`localize`), with its own world scale kept. A role without `Transform` degrades (`L4353`).

31. **The audio key is a one-of.** `AudioKey` holds exactly one of `play`, `music_crossfade { id, stems: [[path, gain]],
    ticks }` and `duck { buses, depth_db, attack, release }` (`L1730` otherwise; `role`, `gain`, `range` belong to
    `play`). Shape validation mirrors the camera key's one-of. `Bus` gained `JsonSchema`; it sits in no committed schema.
32. **Voices.** `play` is a voice: `push_voice`, or `push_on` the role's entity (the old fixed-position `play_at` becomes
    a voice that follows the role). `SequenceAudio` (a per-build resource, unhashed, never snapshotted, reset with every
    rebuild like the `AudioQueue` voice counter) holds each player's voice ids in push order; skip and cancel stop them
    over 6 ticks (the dialogue `cut_fade_ticks` default); a Completed beat lets them play out. A player the game
    despawned is pruned at the top of `sequence_update`.
33. **`music_crossfade`** is `AudioQueue::music_crossfade`. A skip applies the last pending one (by `at`, then document
    order) and emits its `KeyApplied`; the earlier ones are dropped. It is never undone: the music after the beat is
    the game's.
34. **`duck`** is `duck_start` under one key per player, `sequence:{pid}`: a later duck key replaces it. Every end
    (Completed, Skipped, Cancelled) releases it over the last duck key's `release`; a skip drops unplayed duck keys.
35. **The camera-zone override.** While a role's binding holds a `saved_rig` the zone pass skips that camera
    (`overrides_camera`, derived, no new field), so `RigState.zone`/`base` stay as the override found them. `restore`
    takes the saved rig and clears it on the player and the binding, ending the override; inside a zone it writes the
    zone's `base` (or the saved rig when none), clears `zone`, and the next zone pass re-enters whichever zone the
    target stands in. Writing the saved rig would make `resolve_zone` adopt the zone's rig as the base. Amends
    decision 7: a rig key with no saved rig saves.
36. **Known limits.** A checkpoint restore or world rebuild mid-beat forgets the voice ids (earlier voices play out,
    a later skip cannot stop them) and drops the duck (the rebuild's blanket stop drops every manual duck). A beat
    that ends without `restore` keeps its rig, and the zone system resumes from it.
37. **The seat.** `.sequences()` makes `scene_physics::assemble_schedule` put `sequence_update` right after
    `path_follow` and before every game Sim system. `sequence_update` is no longer public (only `SequenceEvents` is
    re-exported), and a game system named `"sequence_update"` under `.sequences()` is `L4018`. Calls to
    `play`/`skip`/`cancel`/`release` made from a game system take effect at the next tick's update; made between
    ticks, they take effect on the next tick, as before. A schedule without `.sequences()` is unchanged.
38. **The preview.** `ludion render --scene S --sequence D [--bind role=entity]… [--at T]` runs the bare host
    (`bare_driver` with the seat on). The doc is keyed under the scene folder (the content root); each binding names
    the one entity with that `Name`. `--at T` renders after `T + 1` ticks: the world right after the update whose
    playhead is `T`.
39. **What a preview does not run.** No dialogue (a dialogue key degrades with `L4353` and sets no wait, decision 15)
    and no game systems. With no game to release them, every `wait: release` clears the tick it is reached
    (`sequences::release` before each tick). `GameClock` is installed so holds act. `L4352`/`L4353` warnings are
    printed to stderr. W4b: the preview's install skips `L1733`, which the bare host's missing dialogue store raises
    for every dialogue key, so the key degrades with `L4353` as this decision says rather than refusing the doc.
40. **Codes.** `L4355` (`SEQUENCE_PREVIEW_DOC`): the doc is not under the scene's folder, unreadable or not
    `kind: sequence`. `L4356` (`SEQUENCE_PREVIEW_BIND`): a `--bind` entity name matches no entity, or several.
41. **The wire design (R14; shipped in R14, T10-C2b).** `sequence.play { sequence, bindings: {role: entity ref} } -> { player }`;
    `sequence.skip { player }`; `sequence.seek { player, tick }`, which restores the snapshot captured at play and
    steps `tick + 1` ticks with the preview's auto-release, so a seek frame equals the CLI frame. Each is a
    ≤10-line `dispatch.rs` arm into `sequences`; it moves the protocol schema hash, so it ships in R14.
    Replies: `Sequence { player, ended? }` (`SequenceEndKind`), `Ack` for a skip. A seek of an ended player works.

42. **`sequence_trace` (testkit).** `ludion_testkit::sequence::sequence_trace(&mut Engine, ticks) -> Vec<String>`
    steps the engine and logs, per tick, every `SequenceEvents` entry in order and then the wait transitions by
    ascending player id: `0050 e7v0 key dialogue at 50`, `fire <name>`, `end completed|skipped|cancelled`,
    `wait line_end|release at A`, `resume at A`. A wait is a state, not an event, so it is a park/resume pair read
    from `SequencePlayer.wait`, seeded from the world before the first tick: `trace(0..k) ++ trace(k..n) ==
    trace(0..n)`, also across a snapshot restore. The request's tuple shape became text lines: diffable, like every
    testkit trace. An engine without `.sequences()` steps and returns nothing.
43. **The gallery beat.** `examples/gallery/sequence-beat.yaml` plus `sequences/demo.yaml` (a camera `rig` and its
    `restore`, two animation keys, a `to` span, a `path` span, a voice, a `wait: line_end` dialogue key and two
    events, `holds_gameplay`) are proved twice: `tests/sequence_beat.rs` traces the beat under a game builder with
    dialogue (the expected trace is hand-derived in the test: integer ticks, machine-independent, no committed trace
    file), and three goldens render ticks 25, 45 and 160 through the preview. The two agree up to the dialogue key
    (the preview has no dialogue, decision 39). `sequence_update` runs before `dialogue_update`, so a line that
    ends on tick N clears its wait on tick N + 1.
44. **`GoldenTest::with_sequence`.** A scene golden of a previewed tick, exactly `ludion render --sequence --bind
    --at` (`render_sequence_preview`). It refuses a replay, a builder, `view`, `debug_view`, `debug_draw`, `frames`
    and a model document with `SCENE_OVERRIDE_INVALID`; no new code. Its outcome warnings are ignored.
45. **The wire's stash (R14, T10-C2b).** One stash per host (the request did not say): the last `sequence.play`'s
    `(player, snapshot)`, the snapshot taken once, right after the player spawned. A seek of another player is `L4358`
    (`SEQUENCE_SEEK_NO_PLAY`). `scene.load` clears it; a later play replaces it; it survives the seek's own restore,
    `sequence.skip`, the player ending and checkpoint restores. It rides `SnapshotDoc.sequence_seek` (filled only by
    `snapshot::capture`, never inside the stash or a slot, never hashed; a keyframe clones the stored document, it
    never re-captures), so a replay seek landing on a later keyframe still seeks. The seek is a session restore of the
    stash (the engine's stash and checkpoint slots kept across it, accepted by the Planner, the scene path kept, `scene.changed` `restore`) then
    `tick + 1` times release + one tick, `preview::run`'s loop. `L4357` (`SEQUENCE_SKIP_REFUSED`): a skip of a dead or
    `skippable: false` player. A dead bound entity is `L0002` at `/params/bindings/<role>`, checked before anything
    spawns; `tick + 1` over `MAX_STEP_TICKS` is `L3057` at `/params/tick`.

## Waves

- **W1 (shipped):** the document and validator (`L1730`–`L1733`), `play`/`skip`/`cancel`/`is_playing`, `SequenceEvents`,
  camera, animation, ui, audio, dialogue and event tracks, clocks `game` and `sim`, `L4350`–`L4354`, the example and
  `ludion docs sequences`.
- **W2a holds (shipped):** `holds_gameplay`, `wait: line_end`, `wait: release`, `sequences::release`/`holding`,
  `L1734`/`L1735`.
- **W2b per-entity clock domain (shipped):** `SequenceBound { player, bound_sim, bound_game }`, added and removed by the engine on
  the bound roles and their hierarchy children. It gives a per-entity instant `bound_game + (sim_now − bound_sim)`
  while bound. Every gameplay-time reader takes it: `extract.rs` closed forms, `parent_joint.rs`,
  `animation_events.rs`, `blend_clock.rs`, `camera_rig.rs`, `path_follow.rs` and the sequence's own animation stamp.
  At release the gameplay stamps of the entity clock's readers (decision 22) shift back by the lead, so nothing jumps. `docs/game-clock.md`'s "no per-component opt-out" line is amended
  there (request amendment 2, **accepted 2026-11-19, shipped in W2b**).
- **W3a (mechanized):** the transform track (decisions 25–30): anchor pose spans and `kind: path` spans.
- **W3b (mechanized):** audio voices stopped on skip and cancel, `music_crossfade`, duck keys, the camera-zone override
  (decisions 31–36).
- **W4a (mechanized):** built-in schedule placement and `ludion render --sequence --bind --at` (decisions 37–40).
- **W4b (mechanized):** testkit `sequence_trace`, the `sequence-beat` gallery scene,
  `sequences/demo.yaml`, three-tick `--sequence` render goldens (decisions 42–44).
- **Wire (R14, shipped T10-C2b):** `sequence.play/seek/skip` (decisions 41, 45; a protocol schema move).

## Out of scope

- An editor timeline UI, branches and conditions: indefinitely (Pillar 6; the game's Rust decides what plays).

## Owner rulings (2026-11-19)

- Accepted; amendment 2 shipped in W2b. Request amendments 2 (a per-entity clock domain, W2b) and 3 (waits are not a state machine).
- Shipped in W2a (decision 13). `SequenceDoc.clock` becomes an `Option` (a public field type; no game uses sequences, grep of both game roots
  2026-11-19), and `sequences::release` is a single latch taking a handle, not the request's `release(entity)`.
- Accepted. `skippable` defaults to `true`.
- Accepted. The API differs from the request (decision 4): free functions over `&mut World`, one entity per binding.
- Accepted by the owner (2026-11-30): decisions 22 and 42 and W4a, as shipped.

## Status

- W1 mechanized: `crates/ludion-engine/src/sequences/`, `tests/sequences.rs`, `crates/ludion/examples/sequence.rs`.
- W2a mechanized: `sequences/{docs,mod,update}.rs`, `tests/sequences.rs`, `L1734`/`L1735` in `codes.rs`,
  `docs/sequences.md`, `docs/game-clock.md`, the example.
- W2b mechanized: `sequences/bound.rs` (`SequenceBound`, `entity_clock`, bind and release), `sequence_update`, the
  readers (`extract.rs` leaves, `animation_events.rs`, `blend_clock.rs`, `camera_rig.rs`, `path_follow.rs`),
  `GameClock::excluded_q16`, `tests/sequence_clock.rs`, `docs/{sequences,game-clock,camera}.md`, the example. Known
  limits: a checkpoint restore mid-bind rebases the global clock but not `bound_*`; a stamp younger than the lead
  saturates at frame 0 on release.
- W3a mechanized: `sequences/{docs,mod,update,events}.rs` (`TransformKey`, `TransformTo`, `TransformSpan`,
  `SequencePlayer.spans`, `SequenceTrack::Transform`), `path_follow::orient` visible to the crate,
  `tests/sequence_transform.rs`, `docs/sequences.md`, the example.
- W3b mechanized: `sequences/{audio,docs,mod,update}.rs` (`SequenceAudio`, `MusicCrossfadeKey`, `DuckKey`,
  `overrides_camera`), `camera_rig.rs` guard, `Bus` `JsonSchema`, `tests/sequence_{audio,zone}.rs`,
  `docs/{sequences,camera}.md`, the example.
- W4a mechanized: `scene_physics.rs` (`assemble_schedule` seat), `sequences/preview.rs`, `render.rs`
  (`render_sequence_preview`, `sequence_preview_world`), `ludion render --sequence/--bind/--at`, `L4018` for a
  scheduled `sequence_update`, `L4355`/`L4356`, `tests/sequences.rs`, `docs/sequences.md`.
- W4b mechanized: `crates/ludion-testkit/src/{sequence,golden}.rs` (`sequence_trace`, `GoldenTest::with_sequence`),
  `tests/{sequence_beat,gallery,common/mod}.rs`, the `sequence-beat` scene, `sequences/demo.yaml`,
  `dialogue/sequence-beat.yaml`, two paths, `sequences/preview.rs` (a dialogue key no longer refuses the preview),
  `docs/sequences.md`. The goldens are committed for both pinned machines; bless with `ludion test --dir
  examples/gallery --bless --filter sequence-beat` (the bare scene) and `LUDION_BLESS=1 cargo nextest run -p
  ludion-testkit --test gallery -E 'test(/sequence_beat_at/)'` (three PNGs).
- Request 0025 closed 2026-11-30 (game repo); anything still owed from it lives in the owed ledger.
