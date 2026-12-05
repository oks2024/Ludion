---
description: Trail — the fading ribbon two weapon sockets sweep, its fields, slow motion, cuts and limits
---

# Weapon trails: `Trail`

**Scope:** the opt-in `Trail` component that draws the band a blade sweeps between two socket
entities. Sockets are `ludion docs character-sockets`; loose effects (sparks, dust) are
`ludion docs particles`; slowing and holding time is `ludion docs game-clock`; the melee sweep the
band follows is `ludion docs melee-hit-shapes`.

## The loop

1. **Opt in:** `Engine::builder().components(ludion::trail::register)`. Nothing to schedule: the
   engine samples every trail once per tick at the frame boundary.
2. **Author** two sockets on the weapon (children with `Parent` + `ParentJoint` on the hand or weapon
   joint, or a plain `Parent` on an unskinned blade) and a `Trail` naming them as `tip` and `base`.
3. **Check and look** through the game's own binary (`ludion::run` validates against its registry):
   `cargo run -- --scene <scene> --check-scene`, then
   `cargo run -- --scene <scene> --render-out swing.png --frames N` with `N` mid-swing. Bare
   `ludion check-scene`/`render` refuse the scene with `L1013`: `Trail` is not a built-in.
4. **Runnable example:** `cargo run -p ludion --example weapon_trail` — two swinging blades, an
   additive trail with the defaults and an orange `blend: alpha` one, printing each strip's points per
   tick; its test (`crates/ludion/tests/weapon_trail.rs`) proves slow motion, rerun identity and hash
   neutrality.
5. **Gallery look:** `examples/gallery/trails/weapon-trail.yaml`, a sword mid-swing with an additive
   band. Its sockets are plain `Parent` children of a pivot the golden test turns; a skinned weapon
   uses `ParentJoint` sockets as in step 2.

## Format

```yaml
Trail:
  tip:              # entity refs
    index: 3
    generation: 0
  base:
    index: 4
    generation: 0
  life: 0.25
  color:            # block style; a flow list is L1005
    - 2.0
    - 1.6
    - 1.0
    - 1.0
```

| field | default | range | meaning |
| --- | --- | --- | --- |
| `tip`, `base` | required | two distinct live entities with a `Transform` | the band's two edges |
| `life` | `0.15` | `(0, 2]` seconds | gameplay seconds a sample stays visible |
| `color` | `[1, 1, 1, 1]` | channels finite, `≥ 0`; alpha `≤ 1` | linear HDR at the head; channels above 1 feed bloom |
| `blend` | `additive` | `additive \| alpha` | the `ParticleBlend` vocabulary |
| `medium` | none (= `1.0`) | `[0, 1]` | scale on fog's optical depth to the ribbon, as `Sprite`/`Mesh` |

Alpha fades linearly from `color.a` at the head to 0 at exactly `life`; the tail slides off without a
pop. Defaults are omitted on write.

## Rules

- `L2114` refuses the scene: `life` outside `(0, 2]`, a negative or non-finite channel, an alpha above
  1, or `tip == base` (pointer `/base`). `medium` out of range is the schema's `L1014`.
- `L2115` warns once per trail and socket when a socket is dead or has no `Transform`; that tick's
  sample is skipped and the band keeps its older samples.
- **The socket pose is the melee socket's:** each point is the socket's world pose with every
  `ParentJoint` at its clip pose (rest on a miss), so the band runs exactly where a `MeleePose::Socket`
  sweep hits. A `hold` override or a `SkinBone` follower is not applied.
- **Gameplay time, not sim time.** Samples are stamped with `GameClock` time: under
  `GameClock::scale(0.5)` the blade moves half as far per tick and twice as many samples fit in
  `life`, so the band keeps its length and gains points; a held clock freezes it in place.
- **Drawn only.** The sampled history (`ludion::trail::TrailHistory`) is no `WorldHash` term and is
  never snapshotted; the `Trail` component itself is scene state, hashed like any other. Adding a
  trail changes no other component's value.
- A history holds at most 256 samples (`TRAIL_MAX_SAMPLES`); a full one thins its older half, so a
  long `life` at a high tick rate keeps its span at a coarser resolution.
- `Visibility` hidden: the trail keeps sampling and draws nothing.

## Gotchas

- **Empty after a rebuild.** `scene.load` and `engine.restore` start every trail empty; a band that
  was mid-swing at a snapshot does not reappear. Documented, not a bug.
- **A cut restarts the band.** `NoInterpolate` or an engine teleport on the trail entity, either
  socket, or a `Parent` ancestor clears that trail's history, so a teleport draws no band across the
  jump. A teleport written by the host or over the wire **while the sim is paused** is not seen: the
  band bridges the jump for one `life`.
- **World camera only.** A trail on a viewmodel-lens weapon (`ludion docs viewmodel`) is drawn with
  the world camera, not the lens.
- **Crossing bands sort per strip** (by the head's depth): two blades crossing may composite in the
  wrong order for a frame.
- Under present interpolation the head follows the drawn blade between ticks; the rest of the band
  is re-aged to the blended instant, so the tail clip does not step at 60 Hz.

## Next

- `ludion docs character-sockets` — `ParentJoint` sockets on a skinned rig.
- `ludion docs melee-hit-shapes` — the hit sweep a trail shadows.
- `ludion docs particles` — sparks and dust at the impact; `ParticleBlend`.
- `ludion docs game-clock` — `scale` and `hold`, which stretch and freeze a trail.
- `ludion docs post-processing` — the bloom an HDR trail colour feeds.
