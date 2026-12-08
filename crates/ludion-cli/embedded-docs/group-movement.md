---
description: Group movement — one route per formed unit across a map, trails, rejoins, chokepoint locks
---

# Group movement: a formed unit routes across the map as one

**Scope:** the `NavGroup` component on a formation unit, the `nav_group_step` system and the
engine-written `NavGroupRoute`: one coarse route per unit over the sector graph, walked window by
window by a virtual anchor its slots are laid around, with chokepoints taken one direction at a
time. Formations, slots and member statuses are `ludion docs formations`; grids, classes, blockers
and the `NavConfig` rows (`max_group_plans_per_tick`, `sector_cells`, `group_window_sectors`,
`chokepoint_width`, `deficit_cost`) are `ludion docs nav`.

## The loop

1. **Opt in** with `Engine::builder().components(ludion::formations::register)`; it registers
   `NavGroup` and `NavGroupRoute` with the formation components. The types live in
   `ludion::formations`.
2. **Schedule** `spatial3d_rebuild` → `nav_update` → `nav_group_step` → `formation_step` →
   `nav_steer` → the game's mover. A `NavGroup` with `nav_group_step` never run is `L1773`.
3. **Set up a unit:** the formed unit of `ludion docs formations` (`Group` + `Formation` +
   `Transform`, members with `GroupMember` + `NavAgent`) plus a `NavGroup` with a goal. The unit
   routes as the nav class of its first member (ascending entity) with a `NavAgent`.
4. **Command it.** Write `NavGroup.goal` (`at` a point, or `entity` to follow); a new goal replans.
   The anchor and heading of `NavGroupRoute` replace the unit's `Transform` as the slot frame: do not
   move the `Transform` of a routed unit.
5. **Read it.** `NavGroupRoute.status`, `anchor`, `heading_deg`, `trail` and `chokepoints`.
6. **Check the text:** `ludion check-scene <scene>` validates an authored `NavGroup` (`L1771`).

```rust
use ludion::formations::{NavGroup, NavGroupGoal, formation_step, nav_group_step};

Engine::builder()
    .components(ludion::formations::register)
    .nav(NavConfig::default())
    .system("spatial3d_rebuild", spatial3d::rebuild::<Transform, TransformHierarchy>)
    .system("nav_update", nav_update)
    .system("nav_group_step", nav_group_step)
    .system("formation_step", formation_step)
    .system("nav_steer", nav_steer)
    .system("mover", mover) // applies NavSteering.velocity
```

The runnable game is `cargo run -p ludion --example group_bridge`: two 15-member units cross one
6 m bridge in opposite directions; one queues, both narrow to a 2-file block on the bridge and
arrive.

## Format

`NavGroup` (on the unit; invalid fields are `L1771` at their JSON Pointer, every number finite):

| Field | Default | Range / meaning |
| --- | --- | --- |
| `goal` | required | exactly one of `at: [x, y, z]` or `entity: <id>`; an `entity` that is itself a routed unit is followed at its route anchor |
| `speed` | `3.5` | `> 0`; the anchor's metres per second |
| `stop_distance` | `0` | `>= 0`; metres short of a followed entity the unit stops; suspended while the unit, following an entity, holds a granted span it is in or leaving |
| `facing_deg` | none | the facing turned to on arrival; none keeps the route's heading. The turn leaves `anchor` on the goal. A frame on its anchor turns about it, if its slots have room (reached by walking the nav grid from `anchor`) at every heading it will take. An about-face places the front-centre on `anchor` whenever the re-solved slots have room, even from an offset frame; with none it stays centred where the block stood. Otherwise, and for a unit arrived holding a span, the frame turns per `turn.mode`. Such an offset closes as the unit next marches (see formations). An about-face before the unit has marched places the frame and `anchor` on the route if there is room short of the next waypoint and any span (see formations); else `anchor` stays |
| `narrow` | `auto` | `auto` narrows before a chokepoint; `off` keeps the layout |
| `narrow_margin` | `0.8` | `>= 0`; metres kept clear at each side in a narrow span |
| `cohesion` | `0.8` | `0..=1`; share of counted members in place before the anchor advances |
| `cohesion_timeout_s` | `5.0` | `>= 0`; seconds the anchor waits for cohesion, then advances anyway |
| `rejoin_distance` | `24.0` | `> 0`; a member farther than this from the trail plans a rejoin route |
| `queue_setback` | `10.0` | `>= 0`; metres before a chokepoint's entry a queued unit waits |
| `side` | `0` | game-defined; chokepoint locks are shared within one side |

`NavGroupRoute` is written by `nav_group_step` — never insert one; a hand-authored one holding a
value the engine never writes is `L1772`. It is hashed world state in world coordinates, so a
restored world resumes the route.

| `status` | Meaning |
| --- | --- |
| `planning` | waiting for the per-tick plan budget; the anchor stands |
| `following` | the anchor walks `waypoints[index]`, standing on the nav floor along a leg, so it never passes under a rise |
| `queued` | waiting `queue_setback` before a chokepoint a unit of its side holds the other way |
| `at_blocker` | stopped before an `interact` blocker; `blocker` names it |
| `arrived` | at the goal (`stop_distance` short of a followed entity); the arrival turn leaves `anchor` where it arrived (see `facing_deg`) |
| `unreachable` | no route; stands until the goal changes cell (`L4402`, or `L4403` with `goal_lost`) |

`trail` holds the passed waypoints behind the anchor, oldest first, trimmed to the slot depth plus
two rank spacings (`keep`). Each `chokepoints` record is one span on the route: `phase` is `ahead`,
`inside` or `leaving`; `queued_since` is the frame the unit reached its approach (its queue place);
`granted` marks a span the lock pass granted; `from_end` is the direction. `narrow_files` is the
block width the unit is narrowed to, `None` when it keeps its layout.

## Rules

- **Plan budget.** New routes, replans and next windows share `NavConfig.max_group_plans_per_tick`,
  served oldest `planning_since` first, then ascending entity. A unit over it stands `planning`, or
  walks to its window's end and waits there.
- **One coarse plan per route.** The coarse search picks the portals; the first window is refined to
  cells with the clearance-deficit cost and string-pulled. The next window is refined from the
  stored portals when the anchor enters the window's last sector — no new coarse search.
- **Replans** happen only when the goal moves to another sector region, a remaining window leg is no
  longer walkable, the next blocker stop's region turns `Block`, or a stored portal or chokepoint is
  gone after a rebuild. An `unreachable` route replans when its goal changes cell.
- **Moving goals.** A followed entity is tracked each tick: inside its region the last waypoint moves
  with it, else the final window is refined again; the unit stays `stop_distance` behind it. While
  it holds a granted span it is in or leaving, it walks up to the entity (never past it) to clear
  the span sooner; once the span is released it waits in place until the entity is `stop_distance`
  away again. A dawdling entity on the span still holds the unit behind it. A goal entity that
  vanishes stands the unit `unreachable` with `goal_lost` (`L4403`); one that resolves again
  replans.
- **Cohesion.** The anchor advances only while `cohesion` of the counted members are in place.
  Counted: slotted, not `rejoining` or `unassigned`, no `NavGoal`. In place: `in_slot` and within
  `hypot(spacing)` of its slot. After `cohesion_timeout_s` of waiting it advances anyway until
  cohesion is regained, except while the unit holds a granted span it is inside or leaving: then the
  anchor walks on, so a column never freezes on a bridge.
- **Trail and rejoin.** A member whose slot line is blocked follows `trail + [anchor]`; one farther
  than `rejoin_distance` from it, or with no walkable line to it, plans one rejoin route (member
  statuses: `ludion docs formations`). A member on a `Block` node first escapes to the nearest open
  node. Goal routes plan before member rejoins. A rejoin that makes no half-cell progress for 2 s is
  planned again; a member yielding to a span's holder does not count as stalled.
- **Chokepoints.** A narrow passage (under `NavConfig.chokepoint_width`) on the route is a span. A
  unit within `queue_setback` plus one rank spacing of a span's entry is at its approach and stamps
  `queued_since`. Spans whose gap along the route is under `queue_setback + keep` form a **chain**,
  requested and held as one, all or nothing, so two opposite units cannot each hold one span and
  wait for the other. A window is lengthened by up to two sectors so it rarely cuts a chain; a run
  longer than two extra sectors can be cut.
- **The grant.** Among units of one `side`, a span carries one direction at a time: a request is
  granted unless, on one of its spans, a unit going the other way holds it or waits at its approach
  with an earlier `(queued_since, entity)`. A span joined to a held chain after the grant (a new
  window or goal) must win its own grant. Units going the same way train through. A denied unit
  walks to `queue_setback` before the entry and stands `queued`; a replan keeps its queue place.
  Units of different sides never queue for each other. A queued unit's members give way fully to the
  members of a same-side unit holding a span it waits for, and those ignore them, so a column leaving
  the span passes a queue standing on its exit. When two queued units each hold a span the other
  waits for, only the later `(queued_since, entity)` key gives way.
- **Who a `queued` unit waits for.** Read every unit with `query.entities`,
  `{"filter": ["NavGroupRoute"], "include": ["NavGroup", "NavGroupRoute"]}`: the holder has the same
  `side`, a `chokepoints` record with the same `id` and the other `from_end`, and that record
  `granted` or `inside`/`leaving` (an `arrived` holder stands on the span).
- **Narrowing.** With `narrow: auto`, a unit wider than the span allows (less `narrow_margin` each
  side) lays any layout out as a block of `narrow_files` files before it, and reforms once the rear
  has left: each record is released `keep` metres past its exit.
- **A closed span backs the unit out.** A blocker closing under the anchor jumps it back to its
  newest walkable trail point, the trail is cut there, the route replans and its occupancy drops;
  members past the closure rejoin round it.
- **An ungranted unit inside a span stands.** A unit queued inside a span it was never granted (a
  mid-span edit) stands `queued` where it is. The holder is never stopped for it. It walks on once
  no unit going the other way holds the span, and its anchor never jumps.
- **An `unreachable` unit inside a span keeps holding it** until its goal changes: it stands there.
- **An `arrived` unit holds the span it stands in** (P17, provisional). A goal inside a span keeps
  its record `inside`, so a unit parked on the deck holds the span until it walks off. A unit
  following an entity also holds a span it is `leaving` while it stands, reforming to its own
  layout, until neither its anchor nor any member is on the span. An arrived point goal past the
  exit holds nothing. So an entity parked within its follower's formation depth of a span's end
  holds that span, through the follower, for as long as it stands there.
- **Reversing inside a span** keeps the queue place; the span stays occupied as `leaving` until the
  unit has walked `keep` past it, and the new direction asks for its own grant.
- **Two units reversing on one span** (after a goal that walked back past them) go one at a time,
  earliest `(queued_since, entity)` key first; the first walks without taking a grant, so the span
  is never granted both ways, and it walks on after its own old-direction record releases. The
  second shares the span once that record releases. A reverser's new direction holds the span
  against units going the other way from the moment it turns. A unit that has turned on a span never
  waits behind one that merely waits with an older key, only behind holders, and behind a holder with
  no grant only if that one's key is earlier. Two units turned toward opposite ends on one span go in
  key order, and the later one stands until the first has passed.
- **Deterministic.** Planning and locks are serial in `(planning_since, entity)` order from hashed
  state; the walk runs in parallel chunks written back ascending. The coarse layer is derived, never
  hashed. The result is the same at any thread count and after `engine.restore`.
- **Codes:** `L1771` invalid `NavGroup`; `L1772` a hand-authored `NavGroupRoute`; `L1773`
  `nav_group_step` never ran; `L4402` goal unreachable (once per strand); `L4403` goal entity lost;
  `L4404` a member stranded. Each has `ludion explain L####`.

## Gotchas

- **The coarse layer is built only while a `NavGroup` exists.** It is derived and updated once
  per tick after the blocker overlay; a world without a `NavGroup` pays nothing for it.
- **A span off the centre line counts only if the route crosses it.** A walk along a bank past a
  bridge's mouth does not queue.
- **Two opposite units inside one span** (only after an edit, or a run of spans longer than a
  lengthened window): the later stands `queued` until the other leaves when both hold a grant; an
  ungranted intruder stands until the other leaves (Rules).
- **The passage width is estimated from clearance** and can read up to one cell narrow, so a unit
  may narrow one file more than the gap needs.
- **`narrow: off` keeps the layout**; a unit wider than the span then relies on member avoidance to
  squeeze through.
- **A straggler's stall replan waits while its unit queues.** A rejoining member of a unit that
  gives way to a span's holder never counts as stalled, so a far straggler wedged against a corner
  waits until the queue ends; the delay is bounded by the queue time.
- **A member whose slot lies under a blocker strands** (`L4404`) once it has escaped the blocked
  node; it plans again when its slot moves to another cell.

## Next

- `ludion docs formations` — slots, layouts, member statuses and steering.
- `ludion docs nav` — grids, blockers, `avoidance` and the group `NavConfig` rows.
- `ludion docs ai` — `Group`, `GroupMember` and the machines that give a unit its goal.
- `ludion docs attack-places` — who attacks a target now and where the rest wait on its ring.
- `cargo run -p ludion --example group_bridge` — two units through one bridge.
- `ludion explain L4402` — an unreachable group goal.
