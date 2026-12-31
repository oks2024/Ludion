---
description: PostProcess.motion_blur, per-pixel blur of what moved over one tick
---

# Motion blur

**Scope:** turning motion blur on and knowing what it blurs. The rest of the post chain is
`ludion docs post-processing`; display-rate presentation is `ludion docs presentation`.

A pixel streaks along the way its surface moved on screen between the last two ticks, by camera and
object alike. It runs before bloom. Off by default.

## The loop

```yaml
  - name: look
    components:
      PostProcess:
        motion_blur:
          shutter: 0.5
```

`ludion render --scene scenes/main.yaml --frames 60 --out blur.png`. Render at least one tick: frame
0 has no blur. The engine checkout's `examples/gallery/staged/motion-blur.yaml` has a followed
object, a crossing one and a spinning wheel.

## Format

| field | range | default | choosing |
|---|---|---|---|
| `shutter` | `[0, 1]` | `0.0` (off) | Share of 1/60 s the exposure lasts, at any tick rate. `0.5` is a 180-degree shutter; `1.0` doubles the streaks. |
| `max_streak` | `[0, 0.25]` | `0.05` | Longest streak as a fraction of the frame height (54 px at 1080p). Raise for a stronger sense of speed; lower to keep fast things readable. `0` is off. |
| `samples` | `[2, 64]` | `16` | Taps along a streak. Raise when long streaks band; each tap costs GPU time. |

Out of range is `L1014`. The `PostProcess` may sit on a sim or a presentation entity; on the latter
a presentation system may write it (`ludion docs presentation`).

## What blurs

- The camera's movement, and each mesh's own movement (translation, rotation, scale, and what it
  inherits from a parent).
- The sky and every static surface, through the camera.
- A surface that moves with the camera stays sharp.
- A fast object's blur reaches past its outline, up to half a streak.

## Cuts

A jump is not a streak. No blur for:

- an entity marked `NoInterpolate`, or moved by `teleport_character`, in that tick;
- the camera on `snap_rig`, or `NoInterpolate` on the camera or its `CameraOffset`;
- the camera on a rig written with `blend_in.seconds: 0`, a `CameraZone`'s or a sequence key's
  included, but not on each tick of a rig rewritten every tick (`ludion docs camera`);
- the role of a sequence `transform` key with `over: 0`;
- everything on the first frame after a scene load, switch or restore.

A hand-written teleport (writing `Transform` far from last tick) streaks unless the same tick
inserts `NoInterpolate` (`ludion docs presentation`).

## Time and determinism

- A slowed `GameClock` shortens the streaks by itself. A held tick has none, camera included.
- With `present_interpolation`, the refreshes between ticks reuse the newer tick's motion.
- Velocity is a function of two ticks of world state, with no history image: a tick renders the same
  image every time. A restored frame has no blur.

## Gotchas

- None on the first frame after a load, switch or restore, or on the tick that switches blur on.
- No motion of their own: sprites, particles, billboard shots, volleys, blended meshes (they take
  the motion of what is behind them) and `Static` meshes.
- Clip, tween and IK poses add none; only the entity's own movement counts (a skinned mesh: its
  root).
- Mesh-look shots blur by travel, not spin, and not on the spawn tick.
- Editing a mesh while paused stops its blur; editing the camera stops all of it. Flying the free
  camera (`render.view`) adds none.
- Main frame only: a `PostProfile` view ignores it. The viewmodel stays sharp.
- Where several motions meet, blur past an outline follows the longest one nearby, so a slower
  object's stops at its outline there.
- An object less than about 1 % nearer to the camera than what is behind it does not blur past its
  outline; the effect fades in up to 5 %.
- Colour hidden behind a sharp object is guessed from the background beside it.
- A spin blurs along the chord of the tick's arc.
- A shadow or reflection takes the motion of the surface it falls on: the shadow of a followed
  object smears with the ground.
- Stored reflection probes miss once after the engine update that adds motion blur
  (`ludion docs reflection-probes`).

## Cost

With blur on, only what a tick writes is compared: a mesh entity that had a component written,
and its descendants under `Parent`. A still mesh costs nothing, `Static` or not. Writing an
unchanged `Transform` every tick is what costs, and so does a `ParentJoint`, whose entity and
descendants are compared every tick, as is a mesh whose `Parent` names no live entity. The camera
pays one full pass each time it crosses a border of the 1 km grid.

With 50,000 still meshes and one moving, blur adds under 0.05 ms a tick; comparing all of them
would add about 2 ms (unpinned M5).

On the GPU, blur adds about 0.3 to 0.5 ms to a 1080p frame at 6 samples and about 0.3 to 1 ms at
16, where reducing each tile in one pass added about 1.3 to 2 ms and 1.5 to 3 ms (middle values over
three scenes, unpinned M5; a busy machine can double them). The cost grows with `samples` and with
the share of the picture that moves.

## Next

- `ludion docs post-processing` — the chain motion blur sits in.
- `ludion docs presentation` — interpolation and the snap rules.
