---
description: Unit formations — slots in a block, wedge or custom layout, members walking to them, gaps
---

# Formations: a unit's members walk to their slots and hold them

**Scope:** the `Formation` component on a unit, the `formation_step` system, the engine-written
`FormationSlot` (per member) and `FormationState` (per unit), and how `nav_steer` brings members
onto their slots. Groups and members come from `ludion docs ai`; agents, grids and avoidance from
`ludion docs nav`; the neighbour index from `ludion docs spatial-3d`.

## The loop

1. **Opt in.** `Engine::builder().components(ludion::formations::register)` registers `Formation`,
   `FormationSlot` and `FormationState`, plus `Group`, `GroupMember` and `GroupRoster` if absent, in
   either order with `ai::register_machine`. A game that never calls it keeps its registration order
   and `WorldHash`. The types live in `ludion::formations`, not the prelude.
2. **Schedule** `spatial3d::rebuild` → `nav_update` → `formation_step` → `nav_steer` → the game's
   mover. Nothing runs `formation_step` implicitly; a `Formation` with it never run is `L1773`.
3. **Set up a unit.** The unit entity carries `Group` + `Formation` + a `Transform` (its world
   translation is the slot frame's anchor, the front-centre; its rotation is ignored). Each member
   carries `GroupMember { group: Some(unit) }` + `NavAgent` (+ `SpatialVolume` on the agent's
   `neighbor_layers` for avoidance neighbours). Missing pieces are `L4401`.
4. **Command it.** Move the unit's `Transform` to march, set `facing_deg` to turn, change `layout`
   or `spacing` to re-form, remove a member's `GroupMember` (or despawn it) to open a gap. A
   `NavGroup` on the unit replaces moving its `Transform`: the route's anchor and heading drive the
   slot frame (`ludion docs group-movement`).
5. **Read it.** `FormationSlot` on each member; `formation_slot_world(world, unit, slot)` and
   `formation_gaps(world, unit)` (each open gap's world point and opening tick) from the state.
6. **Check the text:** `ludion check-scene <scene>` validates an authored `Formation` (`L1770`).

```rust
use ludion::ai::{Group, GroupMember};
use ludion::formations::{Formation, FormationBlock, FormationLayout, formation_step};

Engine::builder()
    .components(ludion::formations::register)
    .nav(NavConfig::default())
    .system("spatial3d_rebuild", spatial3d::rebuild::<Transform, TransformHierarchy>)
    .system("nav_update", nav_update)
    .system("formation_step", formation_step)
    .system("nav_steer", nav_steer)
    .system("mover", mover) // applies NavSteering.velocity
```

The full runnable game is `crates/ludion/examples/formation_turn.rs`
(`cargo run -p ludion --example formation_turn`): 24 members form a 6-file block, the unit turns
90°, and every member ends within 0.2 m of its slot. A member's `GroupMember.group` is an entity
reference, so the example spawns the unit and its members in Rust.

## Format

`Formation` (on the unit; invalid fields are `L1770` at their JSON Pointer):

| Field | Default | Range / meaning |
| --- | --- | --- |
| `layout` | required | `block: { files }` (`files >= 1`), `wedge: {}`, or `custom: { offsets }` (1 to 256 `[x, z]`) |
| `spacing` | `[1.2, 1.4]` | metres between files, between ranks; each `> 0` |
| `facing_deg` | `0` | the unit's facing about +y; `0` faces +z, `90` faces +x |
| `turn.mode` | `in_place` | `in_place` turns about the slots' centroid; `wheel` about the inside front flank; a routed unit marching or arrived uses neither, with exceptions (see Turning) |
| `turn.rate_deg_s` | `45` | the slot frame's turn rate, `> 0` |
| `turn.about_face_deg` | `135` | a facing change above this re-solves the slots instead of turning, `> 0` |
| `fill.hold_s` | `4.0` | seconds a gap stays open before the file behind steps up, `>= 0` |
| `fill.paused` | `false` | while `true`, every gap stays open |

Every number must be finite (`L1770`).

```yaml
Formation:
  layout: { block: { files: 25 } }      # or { wedge: {} }, or { custom: { offsets: [[0, 0], [1.2, -1.4]] } }
  spacing: [1.2, 1.4]
  facing_deg: 90
  turn: { mode: in_place, rate_deg_s: 45, about_face_deg: 135 }   # or wheel
  fill: { hold_s: 4.0, paused: false }
```

**The unit frame:** +z forward, +x right, the origin at the front-centre, ranks going back along −z.
Block and wedge slots are rank-major from slot 0 at the front-left; a partial rear rank is centred.
A wedge's rank `r` holds `2r + 1` slots, the point in front. Block and wedge grow one slot per member
up to `MAX_SLOTS` (256); a custom layout has exactly its list's slots.

`FormationSlot` (on each member; written by `formation_step` and `nav_steer`, read it):

| Field | Meaning |
| --- | --- |
| `slot` | the slot index; `None` past the slot count (`L4400`) |
| `at` | the slot's world point this tick; the member's own position when `unassigned` |
| `status` | below |
| `rejoin`, `rejoin_index`, `rejoin_goal` | the rejoin route's waypoints, the next one, and the slot point it was planned for |
| `stall` | a kept rejoin's progress window (`at`, `since`); absent when not rejoining. Engine-written |

| `status` | Meaning |
| --- | --- |
| `in_slot` | within half the smaller spacing of its slot |
| `closing` | farther; walking straight to its slot (after a re-solve, a turn, a step-up) |
| `trail` | a member of a routed unit whose slot line is blocked, following the unit's trail (`ludion docs group-movement`) |
| `rejoining` | walking a rejoin route around something to its slot |
| `stranded` | no way to its slot; it stands (`L4404`) |
| `unassigned` | no slot: the layout is full or cannot be built; it stands where it is, keeps avoidance, seeks nothing (`L4400`) |

`FormationState` (on the unit) is engine-written: the layout and spacing of the last solve, the
frame's `origin` and `heading_deg`, and one record per slot (its `offset`, holding `member`, or
`gap_opened` tick). Read it through `formation_slot_world` and `formation_gaps`; a hand-authored one
holding a value the engine never writes is `L1772`.

## Rules

- **Exact assignment, once per trigger.** Members go to slots by an exact minimum of the total
  squared distance (integer centimetres, ties by ascending entity id). It runs on first sight, a
  `layout` or `spacing` change, and a facing change above `turn.about_face_deg` (the new frame is
  centred where the old one stood; an arrived routed unit's front-centre stands on its anchor).
  Otherwise a member keeps its slot. `GroupMember.role` places no
  one.
- **Turning.** A facing change up to `about_face_deg` turns the frame toward `facing_deg` at
  `rate_deg_s` (in place about the centroid, or wheeling about the front flank on the turn's inside,
  which stands still); members keep their slots and walk with them. A unit with a route turns about
  its front-centre (the route anchor) while marching, in either mode; once `arrived` it turns about
  its route anchor, and an about-face places the front-centre on it, so the anchor stays on its
  goal. The frame turns per `turn.mode` instead, the anchor still standing, if it arrived holding a
  chokepoint span, if it does not stand on its anchor, or if a slot would lack room at any heading
  the turn will take. A slot has room if walking the nav grid from the anchor reaches it, on a node
  with no `Stop` or `Block` mark: a grade of any length passes, while a ledge, a wall, unconnected
  ground and ground behind a closed `interact` door do not. Only a grid or slot change can refuse a
  turn midway. An
  about-face with no room on the anchor stays centred where the block stood, and one from an offset
  frame with room goes onto the anchor. On an about-face before the unit has marched (`following`,
  on no span), the frame is placed on its route, and the anchor with it, if its place is short of
  the next waypoint, a granted span's entry and `queue_setback` before any other; else the block
  stays centred where it stood and the anchor does not move.
- **Marching.** The frame follows the anchor's motion; members steer to their moving slots. A routed
  frame off its anchor closes the offset half a metre per metre the anchor walks, once the unit has
  marched past its first step, on chokepoint spans too, and only while that leaves no more slots
  without room: it never jumps, and a standing anchor never moves it.
- **Gaps hold, then close from the rear.** A member that leaves the group opens a gap held
  `fill.hold_s` seconds (or while `fill.paused`). Once it expires, the member behind it in its file
  steps up one rank, one rank per tick, so the hole walks to the rear and is dropped there. A gap
  with no one behind it takes the rearmost member of a later rank, nearest in x.
- **Re-solves keep held gaps.** Each held gap enters the solve as a phantom member at its world
  point and comes back a gap with its opening tick, so no re-form erases one.
- **Joiners.** A member joining a placed unit takes the nearest expired gap, else the nearest vacant
  slot, else a new slot behind the rear rank (block and wedge; nothing else moves). Never a held gap.
- **Engaged members.** A member with a `NavGoal` is steered by its goal, not its slot; it keeps the
  slot, which is reserved rather than a gap. Remove the goal and it walks back.
- **Steering.** `nav_steer` seeks `FormationSlot.at` directly while the straight line is walkable;
  members never build a flow field. Each seek must pass a one-cell walk on the class grid; when it
  does not, a rejoining or trailing member steps toward the slot's node centre (then the previous rejoin
  waypoint) instead. A `direct` seek keeps its own node-centre step, and an escaping member gets no
  fallback. A blocked line plans
  one rejoin route under `NavConfig.max_path_requests_per_tick` (`rejoining`); a rejoin with no
  half-cell progress for 2 s is planned again. With no route, the member stands `stranded` and reports `L4404` once per strand,
  planning again only when its slot moves to another cell. A flying member seeks `at` in 3D.
- **Settled members give way.** With `NavAgent.avoidance`, a member `in_slot` takes the whole
  avoidance toward a unit-mate still on its way (`closing` or `rejoining`, no `NavGoal`),
  and that mate ignores it; an unassigned member gives way to its unit's slotted members the same
  way; every other pair keeps `avoidance.priority`. 100 members form a 25-file
  block at the default 0.4 m radius within 8.4 s (500 ticks at 60 Hz; worst measured 318 ticks).
- **Deterministic.** Units are solved in parallel and written back in ascending entity order; the
  result is the same at any thread count and after `engine.restore`.
- **Gameplay time.** Gaps are stamped with the gameplay frame and held `round(hold_s / dt)` ticks;
  the frame turns by `rate_deg_s × game_dt`. A held clock holds gaps and turns.
- **`L4400`** (warning, once per unit and count): more members than slots; the extras get
  `slot: None`, status `unassigned`, and stand where they are. Give the unit fewer members, more
  custom offsets, or split it.
- **`L4401`** (warning, once per entity): a `Formation` with no `Group` (the unit is skipped), or a
  member with no `NavAgent` (it gets a slot; nothing steers it).

## Gotchas

- **Without `avoidance`, members only push apart.** The separation push applies and the give-way
  rule does not; a closing member shoves through settled ones. Give members `avoidance`.
- **A way back through a `NavLink` or an `interact` blocker counts as none.** A member cut off from
  its slot by a ladder or a door stands `stranded` (`L4404`) until its slot moves to another cell or
  the straight line opens.
- **Members past 256 slots stand unassigned** (`L4400`); split a larger unit.
- **The unit's rotation is ignored.** Only `facing_deg` turns the frame.
- **A member needs a world pose and the unit too.** One without a `Transform` is skipped silently.
- **`L1773`** fires once when a `Formation` exists and `formation_step` never ran; a wrapper that
  calls it only behind its own guard warns until its first call.

## Next

- `ludion docs ai` — `Group`, `GroupMember` and the machines that order a unit.
- `ludion docs group-movement` — `NavGroup`: route a unit across the map, trails, chokepoints.
- `ludion docs nav` — `NavAgent`, the class grid, `NavGoal` routes and `avoidance`.
- `ludion docs spatial-3d` — the index avoidance neighbours come from.
- `ludion docs components` — the component reference.
- `ludion explain L4404` — a stranded member.
