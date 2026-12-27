---
description: AnimationEvents and stepped playback (Animation.hold): when clip timing is sim input
---

# Animation events

**Scope:** clip timing under game code: the `AnimationEvents` resource that makes it sim input, and
stepped playback (`hold`). The skinned assembly document, clips and `crossfade` are owned by
`ludion docs character-animation`; sockets by `ludion docs character-sockets`.

## AnimationEvents

- Register `animation_events` **before** the system that reads the resource, declaring
  `.query::<(&Animation, &Mesh)>()`, `.query::<(&Animation, &Sprite)>()` and `.query::<(&Animation, &PrefabInstance)>()` (observed even with no prefab in the world; a missing one is `L1126`); a consumer reads
  `events.fired(entity, clip, name)` the same tick.
- A one-shot clip emits an implicit `end`; a clip's own events come from the clip or the assembly's
  `events:` overlay (`L1198` for a malformed one, `L1138` for an overlay on a clip that has its own).
  Only the incoming clip of a crossfade emits.
- A `t: 0` event fires once per clip start, never lost or doubled: on the start tick for a clip stamped by a system
  registered before `animation_events`, on the next tick (with its first clip time) for a later one (a reaction to `end`).
- **A system panic costs that tick's events.** After the resume, an event due on the panicked tick does not fire
  if `animation_events` had not published it; the base clip's (not a blend's or a layer's) can fire one tick late
  instead: always on an entity a holding sequence binds (`ludion docs sequences`), sometimes under a slowed game
  clock, always at half speed or less. Later events fire, and none fires twice. A blend whose `BlendClock` did
  not advance on that tick runs a tick behind and loses nothing. A base clip started on that tick is walked from
  its start on the next; a layer or blend started on it can lose an event at its very start.
- **None off `game`.** A clip on `Animation.clock` `real` or a playhead fires nothing (`end`
  included); one that authored events warns `L2312` once, a presentation entity never.
- **Consuming events makes clip timing sim input.** A retimed or re-imported clip moves the
  `WorldHash` and a replay's recorded run, and a replay root must hold the model files (`clips/`,
  `characters/`, the mesh) — a root without them plays no clip.
- **A `MeleeSwing` socket does too.** `pose: socket:` reads the joint's clip pose in the sim at the
  exact instant, `hold` ignored there as well (`ludion docs melee-hit-shapes`).
- Write `Animation` only when the choice changes, stamped with `ctx.game_frame`, never `ctx.frame`
  (a held gameplay clock restarts the clip late).

## Stepped playback

- `hold: N` on `Animation` shows each pose for `N` sim ticks (default `1`, every tick): `2` is 30 poses
  a second at 60 Hz, `5` is 12 — stop-motion "on twos" at 24 fps. `0` is `L1317`, in files and on the wire.
- The grid is global: the pose is evaluated at the last tick that is a multiple of `N`, so every entity
  with the same `hold` changes pose on the same ticks, whenever its clip started.
- The incoming clock, the outgoing clock and the crossfade weight step together, so a fade is stepped too.
- Visual-only: `AnimationEvents` and the ragdoll pose keep the exact tick, and `set_clip_speed` between two
  steps changes the pose only from the next step (the grid does not drift). It lowers the visible cadence, not the cost: every skinned instance is sampled every extract (`ludion docs character-animation` §Crowd posing).
- A clip switched between steps shows its first pose at once; start clips on the grid or crossfade.
- Review a stepped strip with `ludion render --model <x>.assembly.yaml --crossfade run:idle:0.5 --strip 8 --hold 5`: phases snap to the grid, so neighbours repeat a pose; the output name gains `-hold5`.
- Stepping *inside* a clip is the clip's own `ease: step` keys (`ludion docs voxel-animation` §Format).

## Next

- `ludion docs character-animation` — the skinned assembly document, clips, crossfade and crowd posing.
- `ludion docs character-sockets` — `ParentJoint` on a skinned `Parent`.
- `ludion docs voxel-animation` — the clip format, `events` and `ease: step` keys.
- `ludion docs components` — the `Animation` component's fields and defaults.
- `ludion docs melee-hit-shapes` — start or stop a `MeleeSwing` from a clip event.
