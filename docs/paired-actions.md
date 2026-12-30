---
description: The kind: paired document and check-scene: roles, align offsets, events, contact gaps on posed parts
---

# Paired actions

**Scope:** a two-or-more-role choreography authored as text (`kind: paired`): which assemblies take
part, where each ends up relative to the reference, the named moments, and the part contacts that must
meet. A game can ask whether one can start (§Can it start?) and play a two-role one (§Playing it);
`ludion docs voxel-assemblies` §Ragdolls covers the switches a finished action hands the target to.
Clips are `ludion docs voxel-animation`.

## The loop

1. Write `voxels/choke.paired.yaml` beside the assemblies it names (format below).
2. `ludion check-scene voxels/choke.paired.yaml` prints each role, the align block, the events and
   each contact's gap, or `L1752`–`L1754` with JSON Pointers.
3. A contact over its `max_gap` is an `L1755` warning (exit 0): move the offset or the event time.
4. Add `--json` for the same fields as one object.

## Format

```yaml
format: 1
kind: paired
name: choke                  # required; events fire as `paired:<name>`
roles:                       # a mapping, two or more, sorted on emit
  instigator:
    assembly: humanoid.assembly.yaml   # relative to this file
    clip: carry              # one of the assembly's `clips:`
    scale: 0.125             # the role entity's uniform Transform scale (default 1)
  target:
    assembly: humanoid.assembly.yaml
    clip: idle
    scale: 0.125
    # align_only: true       # instead of `clip`: aligns, plays nothing
    # posture: standing      # a free posture name the game tests
align:
  reference: instigator      # the role every offset is relative to
  moves: instigator          # the role that closes the distance, or `split`
  ticks: 12                  # warp length in fixed ticks
  offsets:                   # one per non-reference role, metres, -Z forward
    target:
      translation:
        - 0.0
        - 0.0
        - -0.5
      yaw_deg: 180.0         # default 0
events:                      # strictly ascending t, unique names
  - name: grab
    t: 0.25                  # gameplay seconds since the start, at speed 1; `end` is reserved
contacts:
  - a: instigator/lower-arm-r
    b: target/head
    at: grab                 # an event name
    max_gap: 8.0             # cells of role `a`
```

Block sequences only. `clip` names a key of the assembly's `clips:`; a blend needs parameters the
document has no place for, and a prefab cannot be a role yet.

## Rules

- **`scale` is the role entity's uniform `Transform` scale.** An assembly cell is 1 unit and an
  assembly has no density of its own; the entity's scale maps a cell to metres, and `offsets` are
  metres. At 64 cells per metre the scale is `0.015625` (1/64): a 0.58 m offset is about 37 cells and
  a `max_gap: 1.0` is 1.6 cm. The gallery scenes place the humanoid at `0.125` (8 cells per metre).
  A wrong `scale` makes every contact gap wrong.
- A role entity sits at `T(offset) · R_y(yaw) · S(scale)`; the reference sits at the identity.
- Each contact poses both roles at its event's `t` (rest for an `align_only` role) and takes the
  nearest pair of cell centres between the two named parts. `gap = max(0, distance − (s_a + s_b) / 2)`
  in metres, reported also in role `a`'s cells (`gap / s_a`). 0 means touching or overlapping. The
  measure is cell-quantized.
- Every event `t` must be at most each clip role's clip `duration`.
- The warp report lists each role's aligned offset, yaw and planar distance from the reference; the
  path from a start pose is `paired_fit`'s.

## Can it start?

```rust
let cast = [("instigator", player), ("target", guard)];
let warp = Warp { distance: 0.6, yaw_deg: 45.0 };
let fit = paired_fit(world, "voxels/choke.paired.yaml", &cast, warp)?;
if fit.fits { /* the action can start */ }
```

`paired_fit(world, path, cast, max_warp)` reads the document at its content-root `path` (loaded on first
use, kept until the next world build; `asset.reload` does not reach it) and changes nothing. It takes
two to five roles (a motor looks through at most four partners) and a cast naming each once. Each cast entity must be alive, unparented, have a
`Transform`, draw the role's assembly (`Mesh` `assembly:`) and have the role's uniform `scale`.

- **The aligned pose.** Each role's offset is applied in the reference's frame, planar (feet height is
  kept). A yaw is the heading of the entity's `-Z` axis, radians about `+Y`. With `moves: <role>` (not the
  reference) the frame is the reference's current pose: that role goes to its offset and every other role
  holds. With `moves: <reference>` the frame is the mean pose the other roles imply, and only the reference
  moves. `split` uses the mean of every role's implied pose, and every role moves.
- **The warp** of a moving role is its planar distance and its absolute yaw change, checked against
  `Warp { distance, yaw_deg }`: `over_warp` names the first role (by name) that exceeds either.
- **Fit.** A role with a `CharacterMotor` is tested standing at its target in the role's `posture`
  (`character_fit_ignoring`, ignoring every other participant: capsules at a 0.5 m offset overlap). `blocked_by`
  is the first role and the lowest-id collider in the way. A role with no motor is not tested.
- `PairedFit { fits, blocked_by, over_warp, roles }`: `roles` holds every role's target `feet`, `yaw`,
  `distance` and `yaw_deg`, sorted by role name. `fits` is true when nothing blocks and the warp is
  within bounds.

## Playing it

> **Register `paired_update` after `animation_events` and before anything that reads
> `AnimationEvents`.** `animation_events` rewrites the resource every tick and `paired_update` appends
> the `paired:` events to it. Registered earlier, the events are wiped before anyone reads them. The
> engine schedules neither system, so a game that never pairs keeps its schedule and hashes.

```rust
Engine::builder()
    .system("pair_driver", pair_driver)        // start, then paired_motion -> move/turn
    .system("animation_events", animation_events)
    .system("paired_update", paired_update)    // after animation_events, before readers
```

- **Start.** `start_paired(world, path, cast, fade, ctx.game_instant)` after a `paired_fit` that fits.
  It refuses with the same codes, and with `L4371` for a cast entity that already ignores another
  collider or whose role `posture` is blocked (earlier postures are restored; nothing is mutated). It sets
  each motor role's posture, stamps a `PairedAction` on every participant and an `IgnoreCollisions` listing every other, and crossfades
  each clip role to its clip over `fade` seconds at speed 1, both `Animation.started` equal. An
  `align_only` role's `Animation` is left alone.
- **Motion.** `paired_motion(world, entity, ctx)` returns `Some(PairedMotion { displacement, yaw, warping })`
  for a participant: a smoothstep warp over `align.ticks`, closed-loop toward the aligned pose
  recomputed from every present participant's current `Transform`, holding the relative pose afterwards. A role whose
  clip carries a `$root` track (`docs/voxel-animation.md`) is driven by it whenever it is not warping: a role that
  does not move from the first tick, a mover from the tick after its warp (travel inside the warp is dropped).
  **Do not also apply `root_motion_delta` to a paired entity.** Feed it to the motor
  each tick: `move_character(world, e, step.displacement)`, `turn_character(world, e, step.yaw)`. A plain
  `Transform` entity applies the same two numbers itself (add `displacement`, set the heading). A
  role that does not move, a missing partner and a held frame give a zero step; off an action it is `None`.
- **Events.** Each document event fires once per participant as a `ClipEvent` with `clip` `paired:<name>`
  and the event's `name`, in ascending entity order after the clip events: `events.fired(e, "paired:choke", "grab")`.
  A `t: 0` event fires on the start tick when `start_paired` runs before the system, otherwise one tick later.
- **End.** The longest clip role's duration (`align.ticks` for a document of `align_only` roles) ends it:
  the remaining events and an implicit `end` fire, and every participant's `PairedAction` and
  `IgnoreCollisions` go on that tick. `end` is not an authorable event name.
- **Abort.** `abort_paired(world, entity, to, fade, game_time)` ends every participant now and returns the cast as
  `(role, entity)`. `to` is a list of `(role, clip)`: those roles crossfade to the clip over `fade` seconds in the
  same call (an empty list leaves the clips alone). A role in `to` that is unknown, repeated or whose `Animation`
  is off the `game` clock is `L4371` and nothing is mutated. `L4375` for an entity not in an action.
- **Lockstep.** A game write that changes a clip role's `clip`, `started`, `speed` or `clock` aborts
  the whole action and warns `L4374` once per entity. End the action with `abort_paired` before writing.
- **Ragdoll.** A participant whose `Animation` or assembly `Mesh` is gone (`switch_to_ragdoll`, a
  despawn) ends only its own role; the other roles play on to `end` and stop ignoring it. A despawned participant is pruned from the others' lists on the next tick.
- **Chaining.** Starting an action with an entity already in one ends that entity's role in the old
  action; the old partner plays on to its own `end`.
- **Witnesses.** `PairedAction { document, action, role, reference, started, fired }` is hashed state on
  each participant and rides snapshots. The partners are the entities sharing `(document, reference,
  started)`; `fired` counts the document events already fired.
  When the `reference` entity is gone, a save names another member of the same group in its place.

`cargo run -p ludion-engine --example paired_action` plays one headless.

## The check-scene report

```
examples/gallery/voxels/choke.paired.yaml: OK (paired choke, 2 roles, 3 events, 1 contact)
role instigator: assembly humanoid.assembly.yaml, clip carry (1 s), scale 0.125, reference
role target: assembly humanoid.assembly.yaml, clip idle (1.2 s), scale 0.125 | at [0, 0, -0.5] m yaw 180°, 0.500 m from instigator
align: 12 ticks, moves instigator
event grab @ 0.25
event hold @ 0.5
event release @ 0.9
contact instigator/lower-arm-r -> target/head @ hold (t 0.5): gap 6.828 cells (0.8535 m), max 8
```

## Looking at it

`ludion render --paired <doc>.paired.yaml` draws the roles at their aligned pose, one cell per phase, and
needs a GPU adapter. The phases are the document's events by default, `--strip N` (2 to 16) evenly over
`[0, end]`, or one `--time T`; `end` is the longest clip role's duration. The camera is `right` unless one
`--views` value names another: one camera for all cells, fitted to every phase, under the model sheet's
studio rig. Each cell is labelled `t <seconds> <events>`.

```
ludion render --paired examples/gallery/voxels/choke.paired.yaml --strip 6
```

It prints a `phase i: t X s [events]` line per phase, then the same contact lines `check-scene` does (and
the `L1755` warnings). `--out` defaults to `<name>.paired-events.png`, `.paired-strip.png` or
`.paired-t<seconds>.png`. A `--strip` outside 2 to 16, a `--time` that is negative or past `end`, or both
flags together is `L1756`.

The gallery scene `examples/gallery/paired-takedown.yaml` plays a takedown: two motor figures are fit,
started and warped, the guard ragdolls on `quiet` (`LimitsFrom::Rest`) and gets up. Its game half is
`takedown_builder` in `crates/ludion-testkit/tests/common/mod.rs`.

## Codes

| Code | Raised for |
|---|---|
| `L1752` | empty or non-mapping root, envelope, wrong type, unknown key (nearest suggested), a role, offset, event or contact of the wrong shape |
| `L1753` | fewer than 2 roles, an unknown `reference`/`moves` role, a missing, extra or reference offset, `ticks: 0`, a non-finite number, `scale` of 0 or less, a role with both or neither of `clip` and `align_only`, an empty name, events out of order or repeated, an event named `end`, a bad contact side, both sides on one role, an unknown `at`, a negative `max_gap` |
| `L1754` | a role's assembly does not load, an unknown clip (nearest suggested), an event past a clip's duration, a contact part the assembly lacks |
| `L1755` | warning: a contact's gap exceeds its `max_gap` |
| `L1756` | `render --paired`: a `--strip` outside 2 to 16, a `--time` that is not finite, is negative or is past `end`, or both flags |
| `L4370` | `paired_fit`: no `kind: paired` document loads at the path (the loader's diagnostics follow); an engine without a project |
| `L4371` | `paired_fit`, `start_paired`: an unknown, repeated or missing cast role, or an entity that is dead, has no `Transform`, is parented, draws another assembly, or whose motor cannot be tested (unknown `posture`); `start_paired`, `abort_paired`: a clip for an `Animation` off the `game` clock |
| `L4372` | `paired_fit`: a cast entity's scale is non-uniform or not the role's `scale` |
| `L1759` | `IgnoreCollisions` lists more than 4 entities (a motor looks through at most 4) |
| `L4373` | `paired_fit`: more than five roles (a motor looks through at most four partners) |
| `L4374` | warning: a game write to a playing role's `Animation` broke lockstep; the action was aborted |
| `L4375` | `abort_paired`: the entity is not in a paired action |

`ludion explain L1752` and the others print the full text.
