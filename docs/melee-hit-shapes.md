---
description: Melee swings — a weapon shape swept along an arc or a clip joint, each target struck once
---

# Melee hit shapes: a weapon swept between ticks, each target struck once

**Scope:** the `MeleeSwing` component, the `melee_step` system, the engine-written
`MeleeSwingState` and its `MeleeHit`s. For shots use `ludion docs projectiles`; for colliders and
layers use `ludion docs physics` and `ludion docs collision-layers`.

## The loop

1. Start a swing: insert a `MeleeSwing` on the attacker (Rust or a scene's `MeleeSwing:` block).
   Restart it by changing its `swing` id; stop it by removing the component. The insertion tick
   sweeps no swing time: it tests the shape at its first pose and strikes what it starts inside.
   The motion runs on the ticks after, so a swing inserted on tick `N` covers gameplay instants
   `[N, N + ticks]`, in step with a clip started on the same tick.
2. Schedule `melee_step` **after** the system that starts swings and **before** the one that reads
   hits. The game schedules it; nothing runs it implicitly. A game that declares queries for the
   drift gate declares `&MeleeSwing`, `&mut MeleeSwing`, `&mut MeleeSwingState` and `&Transform`
   on it, plus `&Animation`, `&AnimationLayers` and `&BlendClock` when it runs socket swings on a
   character (otherwise `L1126`). A game with socket swings schedules `blend_clocks` **before**
   `melee_step`: a socket reads a blend's phase as standing at this tick's instant.
3. Read `MeleeSwingState::new_hits()` on the attacker in a later system and apply damage.
4. Check the text: `ludion check-scene <scene>` validates an authored swing (`L1762`).

```rust
Engine::builder()
    .system("start_swing", start_swing) // inserts or re-ids a MeleeSwing
    .system("melee_step", melee_step)
    .system("strike", strike) // reads state.new_hits()
```

The full runnable game is `crates/ludion/examples/melee_arc.rs`
(`cargo run -p ludion --example melee_arc`).

## Format

`MeleeSwing` (a component; invalid fields are `L1762` at their JSON Pointer):

| Field | Default | Range / meaning |
| --- | --- | --- |
| `swing` | `0` | swing id; a change restarts the swing and forgets who it struck |
| `shape` | required | `sphere`, `box`, `capsule` or `cylinder`; any other shape is `L1762` |
| `offset` | `[0, 0, 0]` | the shape's centre in the pose frame (at angle 0; the joint frame for a socket), metres |
| `rotation` | `[0, 0, 0]` | the shape's Euler XYZ degrees in that frame, as `Transform` |
| `pose` | required | `arc:` or `socket:` (below) |
| `include` | `[]` | when non-empty, only colliders on these `physics.layers` are struck |
| `ignore` | `[]` | colliders on these layers are never struck; an empty name is `L1762` |
| `sensors` | `false` | when `true`, sensor colliders can be struck too |
| `started` | `false` | engine-written once the swing runs; leave it `false` (omitted from text when false) |

`pose: arc:` — a hand-authored arc in the attacker's local space; the angle is linear in swing time:

| Field | Default | Range / meaning |
| --- | --- | --- |
| `from_deg`, `to_deg` | required | start and end angle, degrees, finite |
| `ticks` | required | swing length, `>= 1` (`0` is `L1762`) |
| `axis` | `[0, 1, 0]` | turn axis, normalised at use; zero is `L1762` |
| `pivot` | `[0, 0, 0]` | the point the frame turns about |

`pose: socket:` — the frame follows a skin joint's **clip** pose, sampled in the sim:

| Field | Default | Range / meaning |
| --- | --- | --- |
| `skin` | the attacker | the entity carrying the skinned `Mesh`, normally the attacker's mesh child |
| `joint` | required | a joint of that skin's skeleton; empty is `L1762` |
| `ticks` | required | swing length, `>= 1` (`0` is `L1762`); the game picks the clip window |

```yaml
MeleeSwing:
  swing: 1
  shape:
    capsule: { half_height: 0.6, radius: 0.1 }
  offset: [0.0, 1.0, 1.0]
  rotation: [90.0, 0.0, 0.0]
  pose:
    arc: { from_deg: -90.0, to_deg: 90.0, ticks: 6 }
  include: [enemy]
```

```yaml
  pose:
    socket: { skin: { index: 4, generation: 0 }, joint: hand_r, ticks: 8 }
```

`MeleeSwingState` (written by `melee_step` beside the swing; read it, never write it):

| Field / method | Meaning |
| --- | --- |
| `new_hits()` | this tick's hits, in sweep order |
| `struck` | every hit of this swing id, in report order |
| `elapsed` | swing time in ticks, fractional under a time scale |
| `finished(swing.duration_ticks())` | the arc has run its `ticks`; it sweeps nothing more |
| `struck_entity(id)` | whether this swing already struck `id` |
| `faulted` | an `L4394` was reported; the swing strikes nothing until its id changes |
| `started_frame` | the sim frame this start of the swing began on; part of its diagnostic keys |

`MeleeHit`: `entity` (`Option` — `None` once the target was despawned and the world saved and
reloaded; an `engine.restore` keeps the dead id, which no longer resolves), `fraction` (`0..=1` along that tick's sweep), `point` and `normal` (world space; an
overlap hit has the shape's centre as `point` and a zero `normal`).

## Rules

- **Each target once per swing id.** A target already in `struck` is never reported again until
  `swing` changes.
- **The attacker's subtree is never struck.** Neither its own colliders nor those of any entity
  under it (`Parent`, at any depth: a held weapon, a shield, a gem in the pommel).
- **Solid colliders only, unless asked.** Sensors are skipped; `sensors: true` strikes them too.
- **No tunnelling.** Each tick sweeps the shape from last tick's pose (attacker frame and swing
  time) to this tick's, cut into straight sub-steps so the swept volume strays from the true arc by
  at most half the shape's thinnest size, up to `MELEE_MAX_SUBSTEPS` (64) sub-steps per tick. The
  attacker's own move and turn during the tick count toward the sub-steps. A socket has no closed
  form: its travel is estimated from the world pose at 8 equal steps of the tick (centre travel
  plus bounding radius × turn), and each sub-step samples the clip at its own exact instant, never a
  lerp of the tick-end poses.
- **Deterministic order.** Attackers go in ascending entity order and each tick's new hits in
  `(fraction, entity)` order: the same on any thread count and after `engine.restore`.
- **Attackers sweep in parallel.** One BVH walk and one shape build per attacker per tick; results
  are thread-count invariant.
- **The gameplay clock drives the swing.** Swing time advances by `game_dt / dt` ticks: a held clock
  freezes it (no sweep), a time scale advances it fractionally (`ludion docs physics-time-scale`).
- **Socket swings make clip timing sim input.** The joint pose is read at the exact gameplay
  instant (the skin's clip or blend, crossfade and `AnimationLayers`, in bit-exact `f64`), so
  retiming or re-importing a clip a socket follows moves the hits, the `WorldHash` and every replay;
  a replay root must hold the model files (as for `ludion docs animation-events`). The
  `Animation.hold` grid is presentation-only and ignored; a skin whose clip is off the `game` clock
  is read at its rest pose; `SkinBone` followers are ignored; the
  skin is taken as rigid on the attacker within one tick.
- **`L4394`** (warning, once per start of a swing): an `include`/`ignore` layer not in `physics.layers`, or
  a shape physics refuses; for a socket, a dead or untransformed skin, a skin with no skinned mesh,
  a voxel assembly (its parts are not a socket source) or an unknown joint (the message names the
  nearest one). That swing strikes nothing until its id changes.
- **`L4395`** (warning, once per start of a swing): a tick needed more than 64 sub-steps, so the sweep strays
  further than half the shape's thickness; the message gives both distances. Spread the swing over
  more `ticks`, use a thicker shape or swing a smaller arc.
- **`L1763`** (warning, once): a `MeleeSwing` exists but `melee_step` never ran — register it.

## Gotchas

- **Targets are as of the last physics step.** Physics runs after the game's systems, so a sweep
  sees colliders where the previous step left them. Colliders appear only after the first physics
  step: a swing inserted on tick 0 tests its first pose against an empty world (no fault); a target
  it starts inside is struck on tick 1 instead, where the sweep starts from that pose.
- **An arc's motion starts the tick after insertion.** The insertion tick only tests the first
  pose; the arc turns over the next `ticks` ticks and finishes `ticks` ticks after its insertion
  tick. Time a hit window from the tick after the swing is inserted.
- **A finished swing stays.** After `ticks` the component sits idle; remove it or bump `swing` to
  swing again.
- **A fresh swing always restarts.** Inserting a newly built `MeleeSwing` (`started: false`) starts
  over even under the id of the swing it replaces. Re-inserting a clone of the running swing
  (`started: true`) continues it.
- **Change a running swing in place.** Mutate it through `world.get_mut::<MeleeSwing>(id)` or clone
  it; never rebuild the `MeleeSwing` struct each tick — every rebuilt one has `started: false` and
  restarts the swing, so it re-strikes everything from its first angle.
- **A scene saved after play carries the swing's progress.** It writes `started: true` on the
  `MeleeSwing` and the whole `MeleeSwingState`; loading it continues that swing. Remove both from an
  authored scene to start the swing fresh.
- **An arc is hand-authored.** It does not follow the animation; to follow a hand or a weapon joint
  use `pose: socket:` instead of lining `offset`, `pivot` and `ticks` up by eye.
- **A socket's sub-steps are an estimate.** A clip that curves sharply between the 8 probes of a
  tick can stray further than half the shape's thickness without an `L4395`. Fix it with a shorter
  `ticks` window over the fast part or a thicker shape.
- **Phantom chords.** A looping clip wrapping inside a tick, or an `ease: step` key, teleports the
  joint; the sweep draws a straight chord across the jump and can strike what lies between. Place
  the swing's `ticks` window away from the wrap and the step keys.
- **`asset.reload` / `ludion dev` keep the old clip.** The sim's clip and skin cache is not
  invalidated by `asset.reload`, so a socket swing reads the old clip until the world is rebuilt
  (`scene.load` or a restart).

## Next

- `ludion docs projectiles` — pooled 3D shots swept against physics.
- `ludion docs collision-layers` — declaring the layers `include` and `ignore` name.
- `ludion docs animation-events` — clip events, the usual trigger for starting a swing.
- `ludion docs physics-time-scale` — hit-stop and time scale, which a swing follows.
