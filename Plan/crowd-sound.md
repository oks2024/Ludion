# Plan: Crowd sound — voice pooling, pitch, aggregation, crowd beds

> Status: **evaluation only (2026-12-06); nothing built, owner decision owed.** Driven by an external
> game's request 0020 (painful, needed by its first battle): about 2,000 soldiers fight at once and
> need crowd sound. Every cost below is an estimate from reading the code on an unpinned machine,
> not a measurement; the measurements this plan owes are listed under Phasing.
>
> 2026-12-19: loop playback rate shipped as `AudioQueue::loop_set_rate` / `AudioMessage::LoopRate`
> (`rate`, clamped 0.5–2.0, fractional sink cursor, bit-identical at 1.0), asked for by an external
> game; §B should adopt the name `rate` when built. Positional loops (`AudioEmitter`, zone beds) have
> no rate yet (`loop_set_rate` addresses only `loop_start` loops); the future shape is a `rate` field
> on `AudioEmitter`.

## Problem

The shipped audio (`ludion docs audio`, `audio-space`, `audio-mix`, `audio-zones`; built by
`Plan/audio-ambience.md`) was sized for a handful of emitters per district. The request asks for
2,000 sources within the voice limit, a high-priority hero sound never dropped for a soldier's,
no clicks when the camera moves, the same message log on replay, and a scenario test that checks
the hero's voices in the log. It also notes there is no pitch variation, so repeated clashes sound
mechanical.

## What exists, and where 2,000 sources break

| Seam | Today | At 2,000 sources |
|---|---|---|
| Voice caps | `VoiceCaps` 4 per sound, 64 total, max 256, reserved up front (`ludion-core/src/audio.rs`) | At most 256 sound; that is plenty for the ear, so the limit itself is not the problem |
| One-shot steal | Oldest live one-shot fades out (`Mixer::steal`, `ludion-audio/src/lib.rs`) | A hero hit can be stolen for a footstep |
| Loops past the total | Wait, started in declaration order (`start_waiting`) | The nearest soldiers can be silent while far ones, declared first, play |
| Same-callback copies | `collapse_simultaneous` keeps one voice at the loudest gain and its pan | 50 clashes across the field become one clash in one place |
| Emitter sync | `sync_audio_emitters` (`ludion-engine/src/engine.rs`) walks every `AudioEmitter` each tick and sends a `LoopSync` when gain or pan moves past the resync step | Hundreds of messages per tick from moving soldiers, each cloning its path; the sink's router holds every audible one as declared |
| Audio log | `AUDIO_LOG_CAPACITY` 4096 entries | Holds a few ticks of a battle; a scenario test must fold a `SoundTap` (`ludion-testkit/src/audio.rs`) |
| Occlusion | `max_rays_per_tick` 96, round-robin | Each audible source is re-cast every several ticks; fine once pooling caps the audible set |
| Pitch | None (`AudioEvent` has no rate; the voice cursor is an integer) | Repetition is audible |

**Estimated cost (unmeasured).** Mixing is a scalar loop per voice per output frame: envelope,
bus level, the pan path, and up to two biquads. At roughly 5–20 ns per voice-frame, 256 voices at
48 kHz take about 6–25 % of one core on the audio thread, which never touches the sim or render
frame. The sim-side sync at 2,000 emitters (a typed query, a `world_transform`, a falloff) is
roughly 0.05–0.2 ms per tick, serial at the frame boundary. The real breakage is choice and volume,
not raw mixing.

**Determinism seams.** Audio sits downstream of the sim: messages are a pure function of the
sim, emitted at the frame boundary, logged, never recorded in a replay and never hashed. Engine-side
audio state (`audible_emitters`, occlusion state, `voice_ticks` for one-shot timing) is host state,
never snapshotted. The sink's callback order is wall-clock timed and invisible to every gate. So
any choice made in the engine is deterministic and visible in the log; any choice made in the sink
is neither.

## Options

**A. Voice pooling (priority, then heard gain, then a stable key).**
- *Where:* in the engine. Each tick, after falloff and occlusion, rank every candidate (audible
  emitters, attached voices, and one-shots still live by their end tick, which the engine already
  computes for ducking) and send only the top `total`; a loser gets a `LoopStop` or is never
  started, and a winner coming back fades in. The sink's steal rule changes from oldest to lowest
  (priority, gain, then oldest), a backstop for what the engine cannot see (a device reopen).
- *New surface:* `priority: u8` on `AudioEvent` and `AudioEmitter` (default mid-range); caps stay in
  `ludion.toml`. No new message.
- *Crates:* `ludion-core` (the field), `ludion-engine` (`audio.rs`, the sync step, a virtual-voice
  table), `ludion-audio` (steal and `start_waiting` order), docs `audio` and `audio-space`.
- *Determinism and replay:* ranking keys are positions, authored numbers and `EntityId`/queue order,
  computed serially; no WorldHash, replay or protocol-hash movement. The component schema snapshot
  moves (the new `AudioEmitter` field). Both struct literals break (`AudioEvent` and `AudioEmitter`,
  vigil's two emitter literals included), mitigated by `..` defaults as in A4a.
- *Effort:* the largest phase; about one full Coder context.

**B. Pitch and variants.**
- `pitch: f32` on `AudioEvent` (a rate multiplier, clamped to 0.5–2.0): the sink gets a fractional
  cursor with linear interpolation, about 1.5× a voice's cost while it is not 1.0, and bit-identical
  at 1.0. The engine's clip length for `play_on` and duck timing becomes `ceil(len / pitch)`.
- Variants stay a path the game chooses; the engine ships one pure helper that picks from a list.
- *Effort:* one subtask (`ludion-core`, `ludion-audio`, `ludion-engine`, docs).

**C. Aggregation (clustered one-shots).**
- Engine-side, per tick: `play_at` one-shots of one sound are grouped by an XZ grid cell of
  `cell_m`; each group becomes one voice at its gain-weighted centroid, gain `max × curve(count)`,
  priority the group's highest. Opt-in through `EngineBuilder::audio_clusters(...)` with a cell size
  and a count-to-gain curve; without it the stream is byte-identical. `collapse_simultaneous` stays
  as the sink's same-callback safety, now seeing at most one voice per cell.
- *Determinism:* integer cell keys, sorted; sums in queue order (the sim's system order).
- *Effort:* one subtask, `ludion-engine` and docs only.

**D. Crowd beds (density-driven loops).**
- A few loops whose gains follow how many soldiers are near the listener, per azimuth sector so
  the bed has a direction. A game can build this today with `loop_start` and its own count of its
  own soldiers: one linear pass over 2,000 positions per tick (tens of microseconds, estimated) and
  at most a few `LoopSync`s.
- An engine version (`CrowdSource` tag, a bed config on the builder, sector counting) is one
  subtask with a new component, but there is one consumer; Pillar 6 and "vertical slice before
  general systems" say ship the recipe first.

**E. Raising the 256 cap.** Not proposed: the ear cannot separate more, the mixer reserves its
voices up front, and cost is linear.

## Decisions (proposed; owner to accept)

1. **Voice choice lives in the engine, not the sink.** Why: the request's acceptance reads the
   message log (hero voices, same log on replay); only an engine-side choice is deterministic and
   logged. The sink's caps stay as the backstop.
2. **Rank by priority, then heard gain, then a stable key, with hysteresis.** Why: the request's
   order; a strictly higher priority is never displaced by a lower one, which is the hero guarantee.
   A playing voice keeps its slot unless a challenger is louder by a margin (starting at 3 dB), so
   soldiers at similar distances do not swap voices every tick as the camera moves; swaps use the
   existing 10 ms fades. This answers the "no clicks" acceptance.
3. **Random pitch comes from a stateless integer hash, not the sim's RNG or a separate audio
   seed.** Why: drawing from `DeterministicRng` at the frame boundary would move the WorldHash of any
   game that uses it and couple sound to system order; a second seeded stream is a second RNG to
   keep in step. A hash of (frame, entity or position bits, sound) is reproducible and moves
   nothing, the same method as the GI bake's per-probe ray rotation. Answers the request's open
   question.
4. **Aggregation is engine-side by grid cell.** Why: the sink's global collapse loses position; a
   cell keeps "where" while bounding count.
5. **Crowd beds ship as a documented game-side recipe first;** an engine component waits for a
   second game asking. Why: one consumer, and the recipe needs nothing new.
6. **The 256 cap stays.**
7. **Default-off.** A game that sets no priority, no pitch, no clusters, and stays under its caps
   gets a byte-identical stream. Ranking only drops voices when the candidates exceed the cap.

## Phasing

- **C1 — pooling** (Option A, Decisions 1, 2, 7). Tests: engine-level log tests (hero survives 2,000
  soldier emitters; never more than `total` started; a camera sweep produces no swap inside the
  hysteresis band; byte-identical stream under the cap); sink tests for the new steal order; a
  headless gallery scene with 2,000 emitters and a `SoundTap` scenario test.
- **C2 — pitch and variant helper** (Option B, Decision 3).
- **C3 — aggregation** (Option C, Decision 4).
- **C4 — crowd-bed recipe** in `ludion docs audio-space` (Option D, Decision 5).
- **Measurements owed, on the pinned machines:** the mixer at 256 voices with pitch and filters
  (against the A5b audio budget of 0.5 ms per 10 ms at 48 kHz), and the sim's audio frame-boundary
  step at 2,000 emitters as a profile key.
- **Human gate:** a by-ear battle sitting (repetition, pumping, direction), with the other owed
  audio checks.

## Lifting the Deferred entry

`CLAUDE.md`'s Deferred line ("Audio beyond WAV effects, streamed Ogg music and
`Plan/audio-ambience.md`'s spatial voices, occlusion, reverb zones and music crossfade (HRTF,
Doppler, positional music)") puts voice priority, pitch variation and clustering beyond the shipped
set, so they fall under the deferral. **Trigger:** the owner accepts this plan for the external
game's first battle milestone. Then the line gains "crowd voice management (`Plan/crowd-sound.md`)"
beside the shipped items; HRTF, Doppler and positional music stay deferred. This file does not lift
it.

## Non-goals

- HRTF, Doppler, granular synthesis, positional music.
- A `kind: sound` asset holding priority, pitch range and variants per sound. Trigger: a second
  game, or the same table repeated across many call sites.
- An engine crowd-bed component (Decision 5's trigger).

## Risks

- **Voice churn** if hysteresis is too small: pumping. Needs the by-ear sitting to tune.
- **Message volume** before C1: a scene with hundreds of moving emitters already floods the log.
  C1 bounds it at `total` loop syncs per tick.
- **Struct-literal breaks** in external games for `AudioEvent` and `AudioEmitter` (Option A, and B
  for `pitch`); add `pitch` beside `priority` in C1 (inert until C2) so literals break once.
