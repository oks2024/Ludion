---
description: Trail — a fading band between two sockets or a ribbon behind one point; fields, limits
---

# Trails: `Trail`

**Scope:** the opt-in `Trail` component that draws a fading ribbon behind moving entities. Sockets
are `ludion docs character-sockets`; loose effects (sparks, dust) are `ludion docs particles`;
slowing and holding time is `ludion docs game-clock`; the melee sweep the band follows is
`ludion docs melee-hit-shapes`.

**Two modes**, by which field sits beside `tip`: a **band** (`tip` + `base`) is what the line between
two sockets sweeps, such as a blade; a **ribbon** (`tip` + `width`) follows the one point `tip`,
`width` metres wide and turned to face the camera.

## The loop

1. **Opt in:** `Engine::builder().components(ludion::trail::register)`. Nothing to schedule: the
   engine samples every trail once per tick at the frame boundary.
2. **Author** the sockets and the `Trail`. A band names two sockets on the weapon as `tip` and `base`
   (children with `Parent` + `ParentJoint` on the hand or weapon joint, or a plain `Parent` on an
   unskinned blade). A ribbon names one moving entity as `tip` and gives a `width`; the `Trail` sits
   on another entity (`tip` cannot be the `Trail`'s own).
3. **Check and look** through the game's own binary (`ludion::run` validates against its registry):
   `cargo run -- --scene <scene> --check-scene`, then
   `cargo run -- --scene <scene> --render-out swing.png --frames N` with `N` mid-swing. Bare
   `ludion check-scene`/`render` refuse the scene with `L1013`: `Trail` is not a built-in.
4. **Runnable example:** `cargo run -p ludion --example weapon_trail` — two swinging blades, an
   additive trail with the defaults and an orange `blend: alpha` one, printing each strip's points per
   tick; its test (`crates/ludion/tests/weapon_trail.rs`) proves slow motion, rerun identity and hash
   neutrality. `cargo run -p ludion --example ribbon_trail` is the one-point form: a circling point
   with a tapering ribbon (`crates/ludion/tests/ribbon_trail.rs` adds the cut).
5. **Gallery look:** `examples/gallery/trails/weapon-trail.yaml`, a sword mid-swing with an additive
   band. Its sockets are plain `Parent` children of a pivot the golden test turns; a skinned weapon
   uses `ParentJoint` sockets as in step 2. `examples/gallery/trails/ribbon-trail.yaml` is a ribbon
   behind a circling point.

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

A one-point ribbon that narrows and changes colour along its length:

```yaml
Trail:
  tip:
    index: 3
    generation: 0
  width: 0.4        # metres at the head
  end_width: 0.0    # metres at `life`
  life: 2.0
  color:
    - 4.0
    - 2.0
    - 0.5
    - 1.0
  end_color:
    - 0.2
    - 0.2
    - 0.2
    - 0.0
```

| field | default | range | meaning |
| --- | --- | --- | --- |
| `tip` | required | a live entity with a `Transform` | a band's one edge, a ribbon's centre |
| `base`, `width` | exactly one | entity; `> 0` metres | `base`: the band's other edge; `width`: a ribbon's head width |
| `end_width` | `width` | `≥ 0`, with `width` only | width at `life`; `0` tapers to a point |
| `life` | `0.15` | `(0, 8]` seconds | gameplay seconds a sample stays visible |
| `color` | `[1, 1, 1, 1]` | channels finite, `≥ 0`; alpha `≤ 1` | linear HDR at the head; channels above 1 feed bloom |
| `end_color` | `color` at alpha 0 | as `color` | colour at `life` |
| `blend` | `additive` | `additive \| alpha` | the `ParticleBlend` vocabulary |
| `medium` | none (= `1.0`) | `[0, 1]` | scale on fog's optical depth to the ribbon, as `Sprite`/`Mesh` |

Colour and width are linear in `age / life`. With no `end_color` only the alpha fades, from `color.a`
to 0 at exactly `life`; the tail slides off without a pop. Defaults are omitted on write.

## Rules

- `L2114` refuses the scene: `life` outside `(0, 8]`; a negative or non-finite `color` or
  `end_color` channel, or an alpha above 1; neither or both of `base` and `width` (pointer `/width`);
  a `width` not above 0; an `end_width` below 0 or beside `base`; or `tip == base` (pointer `/base`).
  `medium` out of range is the schema's `L1014`.
- `L2115` warns once per trail and socket when a socket is dead or has no `Transform`; that tick's
  sample is skipped and the trail keeps its older samples.
- **The socket pose is the melee socket's:** each point is the socket's world pose with every
  `ParentJoint` at its clip pose (rest on a miss), so the band runs exactly where a `MeleePose::Socket`
  sweep hits. A skin whose clip is off the `game` clock is read at its rest pose. A `hold` override
  or a `SkinBone` follower is not applied.
- **Gameplay time, not sim time.** Samples are stamped with `GameClock` time: under
  `GameClock::scale(0.5)` the blade moves half as far per tick and twice as many samples fit in
  `life`, so the band keeps its length and gains points; a held clock freezes it in place.
- **Drawn only.** The sampled history (`ludion::trail::TrailHistory`) is no `WorldHash` term and is
  never snapshotted; the `Trail` component itself is scene state, hashed like any other. Adding a
  trail changes no other component's value.
- A history holds at most 256 samples (`TRAIL_MAX_SAMPLES`); a full one thins its older half,
  keeping its time span. An 8 s `life` at 60 Hz is 480 ticks, so its older part keeps a sample only
  every 3 to 6 ticks; a higher tick rate or slow motion thins it further.
- **A jump must be cut.** A game that moves `tip` (or the `Trail`) across the world writes
  `NoInterpolate` on the trail or its tip; nothing infers a jump from the distance.
- **A ribbon faces the camera**, expanded relative to it. Its precision follows the world `f32`
  positions of its samples (about 1 mm at 10 km from the origin, 4 mm at 50 km).
- `Visibility` hidden: the trail keeps sampling and draws nothing.

## Gotchas

- **Seen end-on, a ribbon is edge-on and thin.** Each point's side is smoothed with its
  neighbours'; one left with none (still, or moving along the view ray) borrows theirs, and a ribbon
  with no side at all lies along the camera's right. Where the path reverses, the ribbon folds over
  instead of twisting.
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
- `ludion docs surface-ribbons` — marks that stay on the ground.
