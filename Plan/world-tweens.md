# Plan: World tweens — closed-form motion on a game-written playhead (an external game's request 0001)

> Status: **core mechanized (2026-12-10)** — the `Tween` and `Playhead` components, `tween_sample` in
> `ludion::math`, the extract wiring, `L1640`/`L1641`/`L2310`/`L2311`; only the component schema
> snapshot moved (no protocol hash, golden, replay or budget). **Usage surface shipped (2026-12-10)**
> — `ludion docs world-tweens`, `examples/gallery/world-tweens.yaml` (its pinned goldens are owed),
> the `world_tween_playback` example. **Mesh tracks (2026-12-14, an external game's request 0006)** —
> `color`/`flash` on a `Mesh` without a `Sprite`, an `emissive` track, `L2311` narrowed plus the
> inert-emissive case, `examples/gallery/staged/world-tweens-mesh.yaml` (its pinned goldens are
> owed); only the component schema snapshot moved. **Effects on the playhead (an external game's
> request 0010)** — `ParticleEmitter.clock` and `Animation.clock` (decisions 11–16), `L2310` widened,
> `L2312` new, `examples/gallery/staged/effects-on-a-playhead.yaml` (its pinned goldens are owed).

An external game's request 0001 asks for motion over world entities that the game can run at its own
tempo, jump and rewind. `Tween` is the world twin of `UiTween` (`Plan/ui-hud.md`). This plan is the
design of record.

## Decisions

1. **Extract-only, closed-form.** `Tween` replaces `Transform.translation`/`rotation`/`scale` and
   `Sprite.color`/`flash` at draw time. Nothing is written to the world, so the stored values and the
   world hash are those of an untweened world. It also replaces `Mesh.color`/`flash`/`emissive`;
   for `color` and `flash` a `Sprite` on the entity takes priority over its `Mesh`. *Provisionally
   approved by the Driver, owner to confirm (an external game's request 0006).*
2. **`Playhead` is a component, not a resource.** It sits on an entity, usually a presentation one:
   a presentation system cannot write resources (`L0028`), and several playheads can run at once.
3. **Units.** `start` is `u64` ticks (as `UiTween`), `duration` is seconds, `Playhead.at` is `f64`
   ticks, so `at - start` is exact and sub-tick precision holds at slow tempo.
   `Playhead::advance(rate, ticks)` adds `rate * ticks`; any rate is legal.
4. **The clock is per component:** `real | game | { playhead: <entity> }`; `Tween` defaults to `real`. One
   entity's path runs on one clock. `real` is the sim tick; `game` is the fractional gameplay
   instant, smooth under slow motion (`UiTween`'s `game` clock is the whole tick).
5. **Several tracks on one field.** Ordered by `start`: before the first, its `from`; otherwise the
   last track with `start <= t` plays, so a finished track holds until the next starts and a later
   `start` cuts off an overlapping one. Overlap is legal and not validated (the check would need the
   tick rate); two tracks on one field with the same `start` are `L1640`. The value is a function of
   `t` alone, so forward play, a jump and a rewind agree bit for bit.
6. **`UiEase` and `UiTweenRepeat` are reused**, with one sampling arithmetic shared with
   `ui_tween_sample`.
7. **Transform tracks pose through `WorldAffines::set_posed`,** the presentation-pose seam: children,
   and the lights, decals and particles of the batch, follow. They are posed before clip poses, so a
   clip-posed prefab part wins over its `Tween`.
8. **An unresolved playhead** (dead entity, no `Playhead`, non-finite `at`) skips the whole `Tween`
   with the degraded warning `L2310`. `L2311` skips a `color`/`flash` track with neither `Sprite`
   nor `Mesh`, an `emissive` track without a `Mesh`, and an `emissive` track on a mesh whose
   document authors material. *Provisionally approved by the Driver, owner to confirm (an external
   game's request 0006).*
9. **Why not sequences.** A sequence is a `kind: sequence` document of authored beats, and seeking one
   is a snapshot restore over the wire. A tween is a value of a clock the game owns, cheap to sample
   at any position every frame. `Plan/sequencer.md` is unchanged.
10. **The end snap tests the un-eased progress.** A track is exactly `to` from `u >= 1`, not from an
    eased value of 1, so `out_back` keeps its overshoot. The rule is the shared arithmetic's, so it
    holds for `UiTween` too.
11. **One clock enum, `PlaybackClock`,** for `Tween`, `ParticleEmitter` and `Animation`: one
    vocabulary, so no alias for its old name. It has no `Default`; each component states its own
    (`Tween` `real`, the other two `game`, so existing content keeps its bytes).
12. **Particles run on a playhead too.** A live set is already a closed form of one instant. A
    playhead position stays a signed `f64`, so an endless emitter runs before zero; an unresolved
    playhead draws nothing.
13. **Off `game` a clip is visual-only:** no animation events, root motion or `BlendClock`, and sim
    readers see the rest pose. A playhead is presentation state that can jump or rewind, so no sim
    result may depend on it. `AnimationLayers` and `IkTargets` follow the entity's `Animation`.
14. **Writers that stamp gameplay ticks refuse a clip off `game`** (`AnimGraph::step`,
    `start_paired`, sequence animation keys): switching the clock for the caller would hide the
    fault.
15. **Diagnostics.** `L2310` covers all three components. `L2312` warns when a clip off `game`
    drops authored events or root motion, on sim entities only: a presentation ghost that drops
    footstep events is correct content.
16. **Limits.** Only the last `set_clip_speed` change and the last crossfade are stored, so a
    position before them holds what is stored. A blend off `game` is stateless, so new `params` move
    its phase.

## Out of scope (triggers recorded)

- **`Trail` on a playhead.** A trail draws a per-tick sampled history, which has no closed form, and
  samples the sim pose. Trigger: a game asks for ribbons in a rewound replay.
- Editor UI.
- **A camera or the sun under a `Tween`** uses the stored pose. The camera pose is also read by
  `render.bounds`, UI hit-testing, secondary views, the present blend and the late latch, which would
  all have to take the tweened pose with extract. Trigger: a game asks for a camera on a playhead.
- Under display-paced present the blend pose table holds stored transforms, so a tweened pose updates
  at tick rate there, as clip poses do.
- A `Static` entity's kept meshes do not follow a `Tween`.
- A `flash_color` track (no user).
- `MeshGrid` legend cells and GI injection keep stored values.
- A sim entity may carry a `Tween` (hashed as data, as `UiTween` is); presentation is the intended
  home.
