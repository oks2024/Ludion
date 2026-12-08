# Plan: Formations and group movement

> **C2–C4 mechanized 2026-12-04/05; M4 bench, budget twin and own-cost p99 owed** (see Status). Driven by an external game's requests 0001 (formations)
> and 0002 (group movement over large navigation grids), designed together because 0002 moves a
> whole formation; request 0025 (attack places around a target) is the next consumer of the
> slot-assignment core. Game-facing docs: `ludion docs formations`, `ludion docs group-movement`.

## Problem

The game fields about 2,000 soldiers in 20 units of about 100, ordered to move, attack, hold or follow
the hero, in a line, column or spear wall with a width and facing, across a river valley with two
bridges, hills and woods. A gap the hero cuts in a line must stay visibly open a while: a formation
that refills at once erases the game's best moment.

What exists does not reach it:

- `Group`/`GroupMember`/`GroupRoster` (`ludion-ai`) say who belongs together, not where anyone stands.
- `NavGoal` plans one full A* per agent, 8 a tick (`max_path_requests_per_tick`), stopping at 20,000
  expansions — 2,000 soldiers wait 250 ticks, and a 1 km route on a 1 m grid comes back partial.
  `find_path` also allocates three whole-grid arrays per call.
- A flow field is a whole-grid array per target cell: 2,000 slot targets on a 512 × 512 grid is about
  6 GB, and beyond `flow_radius` (48 m) a walker seeks in a straight line — into the river.
- The crowd test (`crates/ludion-engine/tests/crowd_driver.rs`) fakes a unit with one `NavGoal` per
  soldier at "the unit's stopping point plus its offset". Nothing keeps the shape through a turn, a
  loss or a bridge.

## Design decisions

### Ownership and crate homes

1. **The engine owns both: slots (0001) and unit movement (0002), as two systems that compose but do
   not require each other.** A formation without a route holds or follows its unit entity's
   `Transform` (the game moves it, or it stands); a routed group without a formation still works —
   its members are a one-slot-per-member block. Answers 0001's first open question.
2. **Crate homes, each by an existing boundary rule:**
   - **`ludion-slots` (new, pure, sim tier, depends on `ludion-core` only).** Layout → slot offsets,
     the assignment solver, the gap and fill rules. No ECS, no serde, no nav — `ludion-nav`'s relation
     to its components. Its own crate because 0025's attack rings reuse it with neither machines nor grids.
   - **`ludion-nav`** gains the derived large-grid layer: `Clearance`, a window-local search, and
     `SectorGraph` with chokepoints (decisions 14–16). Pure, no serde, never hashed.
   - **`ludion-components`** holds the registered serde components (`Formation`, `FormationSlot`,
     `FormationState`, `NavGroup`, `NavGroupRoute`) and their `SemanticValidate`, as for
     `NavAgent`/`NavRoute` and `MeleeSwing`. It does not depend on `ludion-ai`, and does not need to.
   - **`ludion-engine`** hosts the systems: new `src/formation.rs` (`formation_step`) and
     `src/nav_group.rs` (`nav_group_step`), plus a member branch in `nav_steer` (`src/nav.rs` is
     2,800 lines — nothing beyond the branch goes in it).
3. **Membership is `GroupMember` — no second membership component.** A `Formation` and a `NavGroup`
   sit on a `Group` entity; members are the entities whose `GroupMember.group` names it.
   `formation_step` buckets every `GroupMember` **once per tick** (one serial query, sorted by
   `(group, entity)`), never calling `ludion_ai::members` per unit (it takes `&mut World`, rescans
   every member, and orders by `role`). Formations use one order: ascending entity id; `role` is the
   game's and does not place anyone.
4. **Registration is an explicit opt-in, never a default.** `ludion::formations::register(r)` (in
   `EngineBuilder::components`) registers `Group`, `GroupMember` and `GroupRoster` if absent —
   `register_machine`'s `get("Group")` guard — then the five new components. Registering `Group` by
   default would move registration order, so scene key order and `WorldHash` would shift for every
   game that registers a machine later (`ludion-ecs` registry order). Games that do not opt in see
   no change.
5. **No protocol command.** Game-written `Formation`, `NavGroup`; engine-written `FormationSlot`,
   `FormationState`, `NavGroupRoute` — reachable over the wire through the existing component
   commands (Pillar 2 parity by construction, the `MeleeSwing`/`MeleeSwingState` pattern). Game
   queries (`formation_slot_world`, `formation_gaps`) are plain functions over `&World`, like `nav_path`.

### Layouts and assignment

6. **Three layout kinds: `block`, `wedge`, `custom`.** A line and a column are blocks of different
   width — the game design gives them no other geometric difference, and one obvious way beats two
   names for one shape (Pillar 6). A spear wall is a block whose meaning is the game's.

   ```yaml
   Formation:
     layout: { block: { files: 25 } }      # or { wedge: {} }, or { custom: { offsets: [[0, 0], [1.2, -1.4]] } }
     spacing: [1.2, 1.4]                   # lateral, depth (metres)
     facing_deg: 90
     turn: { mode: in_place, rate_deg_s: 45, about_face_deg: 135 }   # or wheel
     fill: { hold_s: 4.0, paused: false }
   ```

   - **Unit frame:** origin at the **front-centre** (the point a route leads), +z forward along
     `facing`, +x right. Slot `0` is front-left; slots run rank-major, front rank first, left to right.
   - **`block { files }`:** `ranks = ceil(slots / files)`; a partial rear rank is centred.
     **`wedge`:** rank `r` holds `2r + 1` files, tip forward. **`custom { offsets }`:** exactly those
     slots; members beyond them are unassigned and keep pace with the anchor (`L4400`, once per change).
   - At most `MAX_SLOTS = 256` per formation (a hard ceiling like `MAX_COLUMNS`, named in `L1770`);
     members past it are unassigned with `L4400`.
7. **One assignment rule: minimum total squared distance, solved exactly, in the unit frame.**
   Positions are transformed into the unit frame and quantized to integer centimetres; the cost is
   the `i64` squared distance; a Jonker–Volgenant shortest-augmenting-path solver takes members in
   ascending entity id and slots in index order. Integer costs make the optimum exact and the
   tie-break a pure function of that order (ties to the lower id), with no float or thread
   dependence. O(n³) worst case, ~1e6 steps at 100; the C4 bench states it. Rejected: projection
   sort (crosses soldiers on wedges and 0025's rings); greedy nearest (order-dependent).
8. **Stability: a member keeps its slot.** The solver runs only on a **reassignment trigger**: first
   sight, a layout change (kind, `files`, spacing, offsets), a narrowing or reform (decision 13), or
   a facing change above `turn.about_face_deg`. The trigger compares the authored `Formation` against
   a copy in `FormationState` (hashed) — the ECS has no change signal, the `MeleeSwing.started` lesson.
   Losses go through the gap rule; joiners through decision 10.
9. **Gaps hold, then fill by file.** A member that leaves (despawned, or `GroupMember.group` changed)
   leaves a **gap**, stamped with the gameplay tick. It stays open while `game_time < opened + hold_s`
   or while `fill.paused` (the game holds every gap as long as it wants). Then the member one rank
   behind in the same file steps in, and the hole moves back rank by rank, one step a tick; a hole
   that reaches the rear rank is dropped (the rear thins, never re-centres). A file with no one
   behind fills from the nearest occupied rear slot by index; `custom` fills from the next higher
   index. The "behind" relation is a per-layout table in `ludion-slots`.
   - `formation_gaps(world, unit) -> Vec<([f32; 3], u64)>` gives the open gaps' world points and
     opening ticks, so the game can send friends through ("nearby friends push in").
   - **Engaged members keep their slot.** A member carrying a `NavGoal` is the game's to steer (a
     soldier fighting the hero); its slot is reserved, not a gap. Opening a gap is the game removing
     the member or despawning it.
10. **Held gaps survive a solve; joiners never steal them.** In a reassignment each held gap enters
    the solver as a **phantom member** at its gap's position; the slot the phantom wins becomes the
    gap, its opening tick kept — narrowing, reform and about-face cannot erase a gap the game is
    holding. A joiner is not a trigger: it takes the nearest expired gap, else the nearest dropped
    (vacant) slot, else a new slot appended behind the rear rank.

### Turning, steering, cohesion

11. **Turning rotates the slot frame at `turn.rate_deg_s`; members walk to the rotating slots.**
    `in_place` rotates about the slots' centroid; `wheel` pivots about the inside flank, which stands
    still. A moving group's heading follows its route tangent at the same rate, about the
    front-centre. Above `about_face_deg` the change is a reassignment instead (the rear rank becomes
    the front; nobody walks through the unit). Angles go through `ludion_core::math`.
12. **Members steer to their slot's world point, not to the unit** — 0001's second open question.
    `formation_step` writes `FormationSlot.at` each tick; `nav_steer`'s member branch (decision 21)
    seeks it directly when `walkable_line` to it holds, otherwise follows the trail (decision 20).
    A formation **without** a `NavGroup` has no trail: a member whose line to its slot is blocked gets
    one capped route to the slot, planned under `max_path_requests_per_tick` and stored in
    `FormationSlot.rejoin`; if that comes back unreachable it stands, `FormationSlot.status:
    stranded`, and reports `L4404` once per strand.
13. **Narrowing is a temporary width, applied as a reassignment.** `FormationState.width` (files)
    overrides `files` while set; the game edits `files` for its own orders, group movement sets the
    width ahead of a chokepoint (decision 19) and restores it once the rear rank has left the span.
    The solver gives the funnel order for free: nearest to the new slots first, so the front-centre
    enters first and the wings fall in behind.
14. **Cohesion paces the anchor, with an escape.** The anchor advances only while at least
    `NavGroup.cohesion` (default 0.8) of the **counted** members are **in place**: `in_slot` and within
    `hypot(spacing)` of their slot, so a `trail` member is not in place. Counted means slotted, not
    `rejoining` (decision 20) or `unassigned`, and no `NavGoal` (engaged). If
    the anchor has waited `cohesion_timeout_s` (default 5 s) it advances anyway until cohesion is
    regained, so a pinned or stuck member never freezes the unit. The wait start is a hashed
    `waiting_since` tick in `NavGroupRoute`, so a restore resumes the same countdown. No cohesion
    hold while the unit holds a granted span (inside or leaving).
27. **Settled members give way to closing mates.** Members walk at full speed, so near slots
    fill first and a full rank becomes a wall whose gaps (spacing − 2 radii: 0.4 m at the default
    0.4 m radius) a later member cannot pass under shared ORCA avoidance — the squared-distance
    assignment is crossing-free only for synchronised arrival. So between two members of one unit,
    an `in_slot` member takes the whole avoidance toward a `closing`/`rejoining`/`trail` mate
    without a `NavGoal`, and that mate ignores it; every other pair keeps the priority rule. No
    tunable, no hashed state: the roles are read from start-of-tick `FormationSlot.status`.
    Members of a queued unit yield fully to same-side members of the unit holding the span; of a
    mutual pair only the later key yields.
    Rejected: synchronised arrival (timing state, breaks under a moving frame and joiners),
    rank-ordered arrival (a second ordering rule), a rank-crossing assignment cost (the solve
    precedes any fill). Test: 100 members form each layout at the default radius within the time
    `formation_steer.rs` states, equal at 1, 2 and 8 threads.

### Large-grid routing (ludion-nav)

15. **Node ids are not stable; nothing durable keys on them.** `NavGrid::derive` renumbers every node
    on any rebuild (`rebuild_region` included), and a `Block` overlay mark removes only a node's
    in-links. So:
    - Derived coarse data that outlives a derive is keyed by **(cell index, layer rank in the column)**,
      which a derive that does not touch that column preserves. The node → region lookup is a
      transient per-node array rebuilt in one linear pass after every derive.
    - Hashed state (`NavGroupRoute`) stores world coordinates only, as `NavRoute` does.
16. **Window-local search and clearance (C3a).**
    - **`Clearance`**: per node, the link-walk distance to the nearest node missing a link, capped at
      one sector edge (`sector_cells` cells) so a local change reaches at most its neighbour sectors.
    - **`find_path_window(grid, from, to, rect, clearance_need, scratch)`**: A* restricted to a cell
      rectangle, its arrays sized to the rectangle (cell offset × layer rank) and kept in a reusable
      `WindowScratch` — no whole-grid allocation per call (`find_path` allocates three node-count
      arrays, ~12 MB at 1M nodes). It is **clearance-aware**: a node whose clearance is below
      `clearance_need` costs extra per metre of deficit, so a group's route runs down the middle of
      a corridor instead of hugging corners. The result is pulled only through segments whose nodes
      keep at least the raw path's clearance — a taut string-pulled line would narrow the block at
      every corner and put half of it in a wall.
    - **Clearance-keeping pull (C3a):** while a leg `anchor → j` extends, the pull keeps the running
      minimum clearance of the raw nodes `anchor..=j` (reset when the anchor moves) and accepts the leg
      only if every node it steps into has clearance ≥ `min(that minimum, need)`. With `need ≤ 0` the
      threshold is 0 and the pull equals `string_pull`. The cap at `need` is deliberate: a group needs
      only its own width, and without it a route down a wide corridor's medial line could never cut a
      bend.
    - **Deficit cost (C3a):** entering a node costs `deficit_cost × max(0, need − clearance) × step
      length in cells` extra; the term is never negative, so the octile heuristic stays admissible, and
      it is skipped without a clearance or with `need ≤ 0`. `deficit_cost` is a query field; its
      default and its `NavConfig` home are settled in C3c.
17. **The coarse layer: sectors, regions, directed portals (C3b).**
    - Sectors of `sector_cells` × `sector_cells` cells (default 32). Inside a sector, **regions** are
      the connected components over **mutual** links (a↔b both present); layers fall out — a bridge
      deck and the bank under it are different regions.
    - A **portal** is a maximal run of links crossing a sector edge between two regions, one per
      direction: the coarse graph is **directed**, since links are (one-way drops, `Block` marks).
      Portal-to-portal costs inside a region come from one bounded directed Dijkstra per portal.
      A one-way link between two regions **inside** a sector (a drop off a ledge) is a directed
      intra-sector region → region edge, so the coarse graph never loses a connection the grid has.
      `Stop` marks stay walkable in the coarse graph; a refined window records them as blocker
      waypoints and the group halts `at_blocker` there, `NavRoute`'s rule.
    - **Chokepoints** are derived once per class from `Clearance`: connected sets of medial nodes
      (no linked node clearer by half a cell or more — a strict "not below any neighbour" broke the
      line at junction centres and corridor mouths, where a √2 − 1 ≈ 0.41-cell diagonal bump appears,
      while wall and bank slopes rise a full cell per cell and stay non-medial) whose clearance is under
      `half = chokepoint_width / 2`. A set's ends are its **contacts**, the mouths onto the wide side: a
      set node linked to a non-set node at least as clear, from which a walk of at most
      `ceil(half / cell_size) + 2` link steps over non-set nodes reaches clearance ≥ `half` (the wide
      side sits about `half` beyond where the medial line ends, so a set node never touches it
      directly). Connected contacts form one exit; a set with fewer than two exits (an alcove) is no
      chokepoint. Each gets a
      canonical id — the (cell, layer rank) of its first node in that order — and its world entry and
      exit points; every group reads the same chokepoint, so locks agree (decision 19). A medial set
      with more than two ends (a narrow junction) is split at its junction nodes into two-ended
      pieces, each its own chokepoint. Ids are per class; a lock shared across classes of one side
      is out of scope.
    - **Query:** start and goal connect to their regions' portals; directed A* over the portal graph;
      then refine one window (the next `group_window_sectors` sectors, default 3) with
      `find_path_window`. One coarse plan per route: the route stores the portals not yet refined as
      their representative link's endpoint pair (world points), and the next window is refined from
      them when the anchor enters the current one's last sector, with no new coarse search.
    - **A chokepoint's span on a route** is its medial run plus a **corridor**: the narrow nodes within
      `ceil(half / cell_size)` BFS steps of the centre line, claimed in chokepoint order
      (`Chokepoints::span_at`), so a route off the centre line still finds the span. A run that
      never touches the centre line counts only if it **crosses**: its nodes projected onto the line
      between the two ends (`t`) reach both the first and the last quarter, so a walk along a bank past
      a mouth does not count. An end cut by the window inside the middle half counts as mid-span.
    - **Rebuild:** after a region rebuild or an overlay change, the dirty sectors plus their eight
      neighbours are re-derived, the rest reused by (cell, rank) key; chokepoints are recomputed in full
      (a linear pass over narrow medial nodes). The dirty boxes come from `NavGrid`'s change log — the
      last 16 changes (region rebuilds with their old column counts, overlay diffs); when the log has
      rolled past the coarse layer's generation, or the grid was built afresh, the update falls back to
      a full build. A test pins partial rebuild = full build, including a
      rebuild that changes the node count (a bridge added) — the continuous-run-equals-restore guarantee.
    - **When built:** at load — the first `nav_update` of a world whose scene carries a `NavGroup`
      builds it for that group's class; a group added later builds it on its class's next
      `nav_update`. A world with no group pays nothing, at load or at restore.
18. **Stated limits** (target map **1024 × 1024 cells at 1 m**, one class; provisional, P3; the grid
    ceiling stays `MAX_COLUMNS`). Release figures on the pinned machines; the C4 bench measures them,
    the budget entry follows the pinned runs.

    | Item | Limit at the target map |
    | --- | --- |
    | Coarse layer + clearance + chokepoints, per class | ≤ 16 MB |
    | Coarse layer full build (also paid on every restore of a world with groups) | ≤ 250 ms |
    | One group plan: coarse search + first window | ≤ 1.5 ms, no whole-grid allocation |
    | Group plans per tick | `max_group_plans_per_tick`, default 4 |
    | `nav_group_step` + `formation_step`, 20 groups of 100, steady march | ≤ 1.0 ms |
    | Per-group hashed route | ≤ 16 KB |

    **Restore cost** (request 0010's concern): the coarse build is added to the grid re-sample a
    restore already pays. Keeping derived `Nav` across a restore whose static colliders are unchanged
    belongs to 0010's plan; this plan only states the figure.

    **Measured** (pinned RTX 3090, release, 8 threads, `formation_bench`; one run): coarse build in
    engine 224 ms (restore 367 ms; direct 185 ms, 533 ms on one thread); heap 9.4 MB; group plan own
    cost p50 0.55 ms, p99 1.76 ms (crossing 1.80, same bank 0.26); `nav_group_step` +
    `formation_step` median 0.99 ms (1.07 on one thread); largest route 786 bytes; slot solve at 100
    members 0.51 ms p50. The plan own-cost p99 breaches 1.5 ms: that limit is **owed** (attribution
    and ranked options in `Plan/crowd-frame-cost.md`, Decision-18 limits owed).

### Group movement (engine)

19. **One route per group, walked by a virtual anchor; friendly chokepoint locks.** `NavGroup` on the unit:

    ```yaml
    NavGroup:
      goal: { at: [120.0, 0.0, -40.0] }     # or { entity: <hero> }
      speed: 3.5
      stop_distance: 0.0                   # a followed entity: stop this far short
      facing_deg: 0                        # optional: turn to it on arrival
      narrow: auto                         # or off
      narrow_margin: 0.8                   # metres kept clear at each side in a narrow span
      cohesion: 0.8                        # share of counted members in place before the anchor advances
      cohesion_timeout_s: 5.0
      rejoin_distance: 24.0                # farther than this from the trail: plan a rejoin route
      queue_setback: 10.0                  # metres before a chokepoint a queued group waits
      side: 0                              # game-defined; locks are shared within one side
    ```

    **Every number is a text tunable**: these, `Formation`'s, and new `NavConfig` fields
    (`max_group_plans_per_tick` 4, `sector_cells` 32, `group_window_sectors` 3, `chokepoint_width`
    8 m). Only hard ceilings (`MAX_SLOTS`) stay constants.

    - `nav_group_step` plans serially in (`planning_since`, entity) order — oldest waiter first —
      under the budget (the rest wait in `planning`),
      and advances the anchor along the refined waypoints at `speed`, paced by cohesion. It writes
      `NavGroupRoute` (hashed): coarse portal points and refined waypoints in world coordinates, the
      trail tail (decision 20), `index`, anchor position and heading, `status` (`planning`,
      `following`, `queued`, `at_blocker`, `arrived`, `unreachable`), and for each chokepoint on the
      route its canonical id as a world point with its entry/exit waypoint indices and `queued_since`.
    - **The chokepoint record:** `from_end` is the crossing direction of the run (the end nearer the
      entry); `width = 2 · min_clearance + cell_size` over the span; `phase` (`ahead`, `inside`,
      `leaving`) is measured along the route to `enter_at` and `leave_at`, the points where the route
      enters and leaves the span; `left_m` is the distance walked since `leaving`; the record is
      released `keep` metres past `leave_at` (`keep` = slot depth + two rank spacings, the trail
      length); `granted` marks a span the lock pass granted, kept until release.
    - **Narrowing** (decision 13): a unit wider than the span allows lays **any** layout out as a
      temporary block of `narrow_files = floor((width − 2 · narrow_margin) / spacing[0])` files, at
      least 1, from its approach until release; a hand-set `FormationState.width` on a unit without a
      route also lays any layout out as a block.
    - **Chains:** a unit's spans whose gap along the route is under `queue_setback + keep` form a
      chain, stamped at the first one's approach and requested and held as one, all or nothing — so
      when one span is released the next is already at its approach, and two opposite units cannot
      each hold one span of a narrow T or a short plaza and wait for the other. A window is lengthened
      by up to two sectors so it never ends inside a span or cuts a chain; a run of spans longer than
      that can still be cut, the known limit.
    - **Locks:** a chokepoint is **one direction at a time among groups of the same `side`**. A
      request (a fresh chain, or the ungranted suffix a new window or goal joined to a held chain) is
      granted unless, on one of its ungranted spans, a unit going the other way holds the span or
      waits at its approach with a smaller (`queued_since`, entity) key; a span joined after a grant
      wins its own grant. Same-direction groups follow in a train; an opposing friendly group waits
      `queue_setback` metres before the entry — clear of the mouth, so the holder's column can leave —
      in `queued` until the holder releases. **Occupancy beats stamps:** a group inside or leaving a
      span holds it whatever the stamps say. **Leftover:** two opposite occupants (only after an edit,
      or a chain longer than a lengthened window) — the later key stands `queued` until the other
      releases; it does not back out. A replan keeps `queued_since` when the new route's chokepoint has
      the same world point, so re-routing never loses a group its place in the queue; a reversal inside
      a span keeps it occupied as `leaving` until the unit walks `keep` past it. **Groups of
      different sides never queue for each other**: enemies meeting on a bridge is combat, the game's
      to resolve; the engine keeps steering both. The lock is recomputed each tick from the groups'
      hashed stamps — no resource holds queue state, so a restore needs nothing extra.
20. **Members follow the trail.** `NavGroupRoute` keeps the passed waypoints back to at least the
    formation's depth behind the anchor (more while narrowed: the column is longer), so the rear of a
    column always has a trail. A member seeks its slot when `walkable_line` to it holds; else the
    nearest trail point ahead of its own projection onto the trail, when `walkable_line` to that holds;
    else — or when farther than `rejoin_distance` — it **rejoins**: one capped `find_path_window` to
    that trail point, under the existing `max_path_requests_per_tick`, stored in
    `FormationSlot.rejoin` (hashed waypoints). If the way back leaves the window, the rejoin retries
    once through the coarse search (portal path, then a window toward the trail point); if that
    fails the member stands `stranded` with `L4404`. `FormationSlot.status` (`in_slot`, `closing`,
    `trail`, `rejoining`, `stranded`) is readable by the game. No member reads a flow field.
    **Trail start:** a refined window's waypoint 0 (the anchor's own start) never enters the trail,
    except as the first point of a route whose trail is empty when the anchor first moves; trimming
    never drops the newest point. **Order:** `nav_steer`'s serial phase plans in two passes, `NavGoal`
    routes first and member rejoins after, so rejoins never starve goal routes of the path budget.
21. **The member branch in `nav_steer`.** In the serial phase it comes **before** the per-target
    flow-field build (`steer.node = grid.node_at(target); cache.field(…)`), so members never create a
    field — otherwise every slot cell would get one. Precedence: `NavGoal` > formation slot >
    `NavAgent.target`. Every member's seek velocity is **grid-checked** (a one-cell walk along it must
    stay on the class grid, as the avoided velocity already is), avoidance or not — the plain seek is
    not checked today, so without this the river claim would not hold; a failed check falls to the
    trail seek. ORCA is unchanged; static-edge ORCA stays out of scope (`Plan/nav.md`'s trigger), and
    the C4 scenario asserts no member stands on a node-less cell, the trigger's detector.
    **Escape first:** a member standing on a `Block` node (a blocker dropped on it) walks to the
    nearest open node before anything else steers it — a capped deterministic search over
    floor-geometry steps (links into blocked nodes are cut), kept while it is still a live escape
    and replanned otherwise. It stops strictly under half a cell from the open node, so a member on
    the shared edge keeps stepping. A member whose slot lies under the blocker then strands (`L4404`).
22. **Replanning mirrors `NavRoute`'s `plan_reason`.** A group route is planned again for: `new`,
    `retry` (budget), `goal_moved` (goal in another region), `window_blocked` (a leg of the current
    window no longer walkable — a bridge closed mid-march), `blocker_closed`, and `chokepoint_moved`
    (a stored chokepoint id no longer exists after a rebuild). Re-planning runs the coarse search and
    re-refines from the anchor only. A test closes one bridge mid-crossing and the group re-routes to
    the other. **Mid-span back-out:** a replan whose anchor stands on a blocked node starts from the
    newest walkable trail point; the anchor jumps back there, the trail is cut at that point (members
    past the closure rejoin round it) and its occupancy of the closed span drops. An `unreachable`
    route replans when its goal changes cell (an off-grid goal plans once). A goal entity that
    vanishes sets `goal_lost` with `L4403`; one that resolves again replans as `goal_moved`.
23. **Moving goals.** For `goal: { entity }` the goal point is read each tick; a despawned goal stops
    the group with `L4403`. Inside its region: the final leg is adjusted only if `walkable_line` from
    the previous waypoint to the new goal holds (a region is not convex), else the last window is
    re-refined. In another region: `goal_moved`. `stop_distance` keeps a following unit behind the hero.

### Determinism, hashing, scheduling

24. **Thread-invariant by construction.** `formation_step` maps over units (ascending entity) with
    `par::par_map_chunks`, each a pure function of start-of-tick state, written back in order; the
    solver and fill rules are sequential per unit. `nav_group_step` plans serially, then advances
    anchors per group in parallel. Coarse-layer derivation runs per sector over `ludion_core::par`,
    merged in sector order. Gap time is gameplay time, so a held clock holds the gaps.
25. **Schedule:** `spatial3d_rebuild` → `nav_update` → `nav_group_step` → `formation_step` →
    `nav_steer` → the game's mover. `L1773` (once) when a `Formation` or `NavGroup` exists and its
    system never ran — `L1763`'s pattern.
26. **Hash and schema impact.**
    - Component schemas: the five new types join only registries that opt in (decision 4); the
      component schema snapshot is re-blessed for them. No default registration, so no existing
      game's registration order, scene key order or `WorldHash` moves.
    - Protocol schema hash (`crates/ludion-protocol/tests/schema_snapshot.rs`): unchanged — no
      command, no wire type; `NavConfig` is not a protocol type (C3c confirms before landing).
    - `NavConfig`'s new fields: `NAV_KEY_ORDER` in `crates/ludion-scene/src/nav_block.rs` and its
      pinned engine test (`crates/ludion-engine/src/scene_nav.rs`, the key order of `NavConfig`'s
      schema) grow, and `ludion-scene`'s `nav_schema()` is built from that order; `NavConfig` has no
      entry in the `component_schemas.json` snapshot, so nothing is re-blessed for it. The scene
      emitter omits each field at its default, so existing scenes re-emit byte-identically.
    - A world with no `Formation`/`NavGroup` steers and hashes as before: the member branch is gated
      on `FormationSlot`. No replay, trace or golden moves; a wave that finds otherwise stops and reports.
    - One deliberate output change outside the member branch, a bug fix: the line walk under
      `walkable_line` and `line_exit` (C3a) no longer steps an axis already at its target, so a segment
      whose `to` lies exactly on a cell corner, approached along a diagonal, now walks into `to`'s cell
      instead of skipping it — `walkable_line` and `line_exit` answer differently in exactly that case.
      `string_pull` is unaffected (its legs join cell centres; a seeded corpus test pins it equal to the
      pre-fix pull), and the full check moved no replay or hash lane, so the fix is replay-neutral on the
      committed corpus.

### Codes

| Code | Raised by | Meaning |
| --- | --- | --- |
| `L1770` | `Formation` validate | `files` 0, spacing, `rate_deg_s` or `about_face_deg` not positive finite, `custom` empty or above `MAX_SLOTS`, non-finite offset or facing, negative `hold_s` |
| `L1771` | `NavGroup` validate | non-finite goal; `speed`, `rejoin_distance` not positive; negative `stop_distance`, `narrow_margin`, `queue_setback`, `cohesion_timeout_s`; `cohesion` outside 0..=1. New `NavConfig` fields join `L4032` |
| `L1772` | state validate | a hand-authored `FormationSlot`/`FormationState`/`NavGroupRoute` with a non-finite value or an index out of range |
| `L1773` | runtime, once | `Formation` or `NavGroup` present, its system never scheduled |
| `L4400` | `formation_step` | members past the slot count are unassigned |
| `L4401` | `formation_step` | a `Formation` on an entity with no `Group`, or a member with no `NavAgent` |
| `L4402` | `nav_group_step` | no route to the goal (`unreachable`), naming the goal and the class |
| `L4403` | `nav_group_step` | the goal entity is gone; the group stops |
| `L4404` | `formation_step` / member branch | a member cannot reach its slot or the trail (no route, coarse retry failed); it stands `stranded` |

The next free in each band as of this writing; a wave re-checks `codes.rs` before taking them.

## Open product questions

None blocks C2. The picks were accepted as provisional on 2026-12-04, pending the owner's
confirmation; every number they name is a text tunable.

- **P1 — Gap hold:** 4 s, then file cascade from behind; `paused` holds indefinitely.
- **P2 — An engaged soldier's slot:** reserved while it carries a `NavGoal`; the game opens a gap by
  removing the member.
- **P3 — Map size:** 1024 × 1024 m at 1 m cells is the stated-limit target; a larger battle re-runs
  the C4 bench, not the design.
- **P4 — Opposing units at a chokepoint:** one direction at a time, FIFO, **friendly groups only**;
  enemies meeting is combat. Side-by-side opposing columns on a wide bridge is a later wave if play asks.
- **P5 — Cohesion:** a unit waits below 80% in place, with a 5 s timeout.

## Waves

Each subtask is ~1–2 crates with its own green `check.mjs --scope`.

- **C2 — Formations** (no route; the anchor is the unit's `Transform`).
  - **C2a `ludion-slots`:** the crate — layouts, offsets, the integer JV solver with phantoms, gap
    hold/fill and joiner rules, `MAX_SLOTS`; tests: offsets per layout, optimality against brute force
    on small cases, ties by id, stability under losses, cascade, phantoms keep held gaps through a
    solve, joiners skip held gaps, 256-slot solve time. Workspace, crate-graph doc, determinism denylist.
  - **C2b components and registration:** `Formation`, `FormationSlot`, `FormationState` in
    `ludion-components` with `L1770`/`L1772`; `ludion::formations::register`; tests: validation
    pointers, a game registering a machine before and after the opt-in keeps its order; schema re-bless.
  - **C2c `formation_step` and the member branch:** triggers, turning (both modes, about-face),
    gaps and joiners, the one-pass bucketing, `L4400`/`L4401`/`L4404`/`L1773`; the `nav_steer` branch
    (before the field build, grid-checked direct seek, the no-trail capped route to the slot). Tests: 100 members form each layout, turn, lose 20 and
    fill, hold a gap through a narrowing, no overlap at rest, no flow field created, a member behind a wall
    routes to its slot and one walled off stands `stranded`; traces and
    `WorldHash` equal at 1, 2 and 8 threads and across a mid-turn restore.
  - **C2d docs:** `ludion docs formations`, `examples/formation_turn.rs`, prelude exports, pointers in
    `ai` and `components`; the embedded-docs mirror.
- **C3 — Group movement.**
  - **C3a window search and clearance (`ludion-nav`):** `Clearance`, `find_path_window` with
    `WindowScratch`, clearance cost and clearance-keeping pull; tests: equals `find_path` cost without
    a clearance need, no allocation after warm-up, centre-of-corridor routes, a node-count-changing
    rebuild.
  - **C3b sector graph (`ludion-nav`):** regions over mutual links, directed portals, intra costs,
    chokepoints with canonical ids, partial rebuild by (cell, rank); tests: bridge deck and bank are
    separate regions, a one-way drop yields one direction both across a sector edge and between two
    regions inside one sector, a three-ended narrow junction splits, partial = full build (node count
    changed included), coarse+window cost within a stated tolerance of full A* on small maps.
  - **C3c `nav_group_step`:** `NavGroup`, `NavGroupRoute` (`L1771`), the `NavConfig` fields with
    `NAV_KEY_ORDER`, emitter and its pinned test, `nav_schema()` and the `component_schemas.json` snapshot; coarse build in `nav_update`; planning budget,
    replan reasons, moving goals, cohesion with timeout, `at_blocker`, `L4402`/`L4403`. Tests: around
    a wall, following a moving entity across regions without a per-tick full plan, a closed bridge
    re-routes, cohesion timeout with a pinned member (restored mid-wait), 1/2/8 threads, restore mid-route.
  - **C3d trail and rejoin:** the trail tail, the member branch's trail seek and rejoin routes;
    tests: a long column's rear keeps a trail, a knocked-away member rejoins, a rejoin leaving the window
    goes through the coarse retry, an unreachable one is `stranded`, nobody enters a node-less cell.
  - **C3e chokepoints:** narrowing and reform at chokepoints, the friendly lock, trains, setback;
    tests: two friendly groups from opposite banks both cross, two in one direction train, two enemy
    groups meet without queueing, a held gap survives the narrowing, a group inside the span keeps it
    against an earlier stamp, a replan through the same chokepoint keeps its queue place.
  - **C3f docs:** `ludion docs group-movement`, `examples/group_bridge.rs`, `ludion docs nav` pointers.
- **C4 — Scale.**
  - **C4a scenario:** a test-built 1024 × 1024 m map with a river, two bridges, hills and woods; 20
    units of 100 (two sides) cross to separate goals, two following a moving entity. Asserts: one
    coarse plan per group plus window refinements; no member on a node-less cell; all arrive;
    `WorldHash` and traces equal at 1, 2 and 8 threads and across a restore mid-crossing.
  - **C4b bench:** ignored release bench (`tests/formation_bench.rs`): coarse build time (also as
    paid by a restore) and memory, plan p50/p99, per-tick `nav_group_step` + `formation_step` +
    `nav_steer` at 1 and default threads, solve time at 100 and 256; JSON to
    `target/formation-bench-<os>.json`. Pinned runs owed; the budget entry follows them.

## Out of scope (triggers recorded)

- **Battle meaning** of formations (bonuses, courage, the spear wall's front) — the game's.
- **Terrain** (request 0004, parked): the scenario builds its valley from static colliders.
- **Static-edge ORCA lines** — `Plan/nav.md`'s trigger stands (decision 21).
- **Attack places (0025)** — its own plan; it reuses `ludion-slots` (a ring layout, the solver,
  release rules) and is not built here.
- **Keeping derived `Nav` across a restore** — request 0010's plan.
- **Links (ladders) inside group routes** — trigger: a formation that must climb; portals cross
  ordinary links only.
- **A chokepoint lock shared across nav classes** of one side — trigger: mixed-class armies.
- **Mixed classes in one formation** — trigger: cavalry. A group plans on its first member's class.
- **Flying groups** — trigger: a game asks.
- **A stranded member of a stationary unit replans only when its slot's cell changes**; a periodic
  retry is a leftover (trigger: a game reports members stuck after an obstacle clears).

## Status

- Design written 2026-12-04; two design-review rounds folded in the same day; not started.
- C2 (C2a–C2e) mechanized 2026-12-04: `ludion-slots`, the formation components and opt-in registration, `formation_step`, the `nav_steer` member branch (direct seek, one rejoin route, `stranded`), settled members give way (decision 27), `ludion docs formations` and `examples/formation_turn` (its test proves 1/2/8-thread trace parity); C3–C4 not started.
- C3 (C3a–C3f) mechanized 2026-12-04: in `ludion-nav`, `Clearance`, `find_path_window` + `WindowScratch`, the deficit cost, the clearance-keeping pull, `SectorGraph` (regions, directed portals, partial `update`), the coarse query, `Chokepoints` + corridor `span_at`, the `NavGrid` change log, the sector bench; in the engine, `nav_group_step`, `NavGroup`/`NavGroupRoute`, trail + rejoin, member escape, chokepoint chains, locks + narrowing, back-out, `ludion docs group-movement`, `examples/group_bridge` (its test proves 1/2/8-thread trace parity); C4 not started. Open: a member whose slot lies under a blocker strands (`L4404`).
- C4 (C4a–C4b) mechanized 2026-12-05: `tests/formation_scenario.rs` (256 m check scale in the default suite: 1/2/8-thread parity, restore mid-crossing, rejoin starvation; ignored full 1024 m, 20 × 100: arrival bound, one coarse plan per group, no member on a node-less cell, 1/8-thread and restore trace equality), the scenario's fixes (moving-goal span records, setback jump, same-side give-way, rejoin fallbacks and replan), `tests/formation_bench.rs` (decision-18 limits as release asserts, `OWED` list), `budgets/pinned-rtx3090-formations.toml` (provisional). Owed: plan own-cost p99 (1.76 vs 1.5 ms), the M4 bench + budget twin, the full scenario on the M4.
- P12 shipped 2026-12-05 (`Plan/crowd-frame-cost.md` follow-ups 5–6): a follower holding a span walks up to its hero, never past it, and waits after release; a unit whose goal moves while it is mid-span keeps its lock. P17 (provisional, follow-up 6): an `arrived` unit holds the span it stands in.
- 2026-12-08, per decision 11: a routed unit's slot frame turns about its front-centre while moving, and an arrived one's turn moves the route anchor by the frame's displacement (the anchor is the front-centre only if the frame was on it), except while it holds a span (`a_unit_arrived_on_a_span_turns_without_moving_its_anchor_off_it`); on an about-face before the unit has marched, off any span, the frame is placed on its route when it fits short of the next waypoint, a granted span and the queue setback of any other, else the centroid pin stands (`a_unit_spawned_facing_away_from_its_route_arrives_on_its_goal`, `a_starting_about_face_stops_at_the_first_waypoint`, `a_starting_about_face_never_moves_the_anchor_onto_a_held_span`, `a_starting_about_face_against_a_wall_keeps_its_slots_walkable`, `a_starting_about_face_stops_at_the_queue_setback_of_a_held_span`; a slanted bridge crossing is pinned by `a_block_crossing_a_bridge_at_an_angle_stays_on_its_anchor_mid_span`); a stale `FormationState` no longer pins the anchor (`a_route_walks_on_when_its_formation_state_goes_stale`) (engine-requests/0034; `a_routed_block_turns_round_a_corner_about_its_front_centre`, `an_arrived_unit_turns_in_place_and_marches_on_from_its_front_centre`, `an_arrived_unit_about_faces_and_marches_on_from_its_front_centre`), and a goal entity that is a routed unit is followed at its anchor (0035; `a_unit_following_a_routed_unit_goes_to_its_anchor_not_its_transform`). Open: the frame can stay off its anchor after an about-face while marching, `planning`, `queued`, `at_blocker`, `unreachable` or on a span, after a starting about-face whose stretch is too short, and through the next march from a holding unit, and the kept offset can put slots off walkable ground until the next re-sync; a starting about-face drops the pin's lateral offset, so a flank slot can land in a side wall; the tail of a narrowed column turning off a span can overhang its edge by about a metre.
- 2026-12-08, engine-requests/0038: an arrived routed unit turns about its route anchor, and an about-face places its front-centre there, so the anchor stays on its goal and a retreat lands where it was ordered; this replaces the anchor displacement of the line above (`an_arrived_unit_turns_90_on_its_goal`, `an_arrived_unit_about_faces_on_its_goal`, `a_unit_ordered_to_retreat_25_m_lands_25_m_back`). A frame off its anchor, or a turn that would take a slot off walkable ground, turns per `turn.mode` from start to end (`an_arrived_about_face_beside_a_wall_keeps_its_slots_walkable`, `an_arrived_turn_beside_a_wall_keeps_its_slots_walkable`, `an_arrival_turn_beside_a_wall_traces_the_same_at_1_and_8_threads`). A marching (`Moving`, not `Starting`) frame off its anchor closes the offset half a metre per metre the anchor walks, spans included, while that leaves no more slots without room (`an_offset_frame_after_a_wall_fallback_resyncs_as_it_marches_on`, `an_offset_block_in_a_corridor_shrinks_its_offset`, `an_offset_frame_on_a_span_closes_without_leaving_the_deck`); room means reached by walking the nav grid from the anchor, to a node with no `Stop` or `Block` mark, so grades pass (`an_arrived_90_turn_on_a_slope_pivots_on_its_anchor`, `an_arrived_about_face_on_a_slope_pivots_on_its_anchor`, `slope_turn_traces_the_same_at_1_and_8_threads`), and a turn tests each heading it will take, at most one cell of arc apart at the farthest slot (`an_arrival_turn_tests_each_heading_it_takes`, `an_arrival_turn_never_sweeps_through_an_interact_door`, `an_arrival_turn_at_a_ledge_keeps_its_slots_on_its_floor`, `a_deep_block_turning_beside_a_pillar_never_crosses_it`). A turn's room is decided once and cached as derived state, never hashed or snapshotted, and a later tick's samples are a bitwise subset of the first's, so a hit equals a recompute (`an_arrival_turn_restored_mid_turn_continues_the_same_trace`, `a_blocker_dropped_into_a_turns_sweep_stops_the_anchor_pivot`, `a_turns_cache_entry_goes_when_the_turn_ends_or_the_unit_does`): for 100 members turning 90° at 45°/s (5950X, release), a later turning tick costs 0.033 ms median and 0.076 ms max, down from 0.48 and 1.02, beside 0.032 ms idle. Open: the `turn.mode` turn is not tested for room; a grid or slot change mid-turn can switch pivots; a turn's first tick still costs headings × slots × walk length (about 1 ms for those 100 members), paid again after a restore, a grid or slot change, or a change of the tick's turn step, so a slow `turn.rate_deg_s` or a large unit pays more; many units starting their turns on the same tick pay it together (100 such units cost about 13 ms at 8 threads); the room walk crosses `Block` nodes on the way (refusing them needs a new `ludion-nav` function); an offset does not close while the route is `Starting`; a queued unit's slots can overhang a held span's deck after a starting about-face, from the centroid pin of the line above (0.42 m in `a_starting_about_face_never_moves_the_anchor_onto_a_held_span`).
- Follow-up: mid-leg, the route anchor stands on its nav cell's floor (engine-requests/0037), so on a slope its height steps from cell to cell instead of changing smoothly.
- 2026-12-08, engine-requests/0036: two units reversing on one span toward the same end go in lock-key order instead of deadlocking on each other's carried records (`two_followers_reversing_on_a_span_both_follow_their_hero_back_front_unit_first` and `_rear_unit_first`).
- 2026-12-08, review of the above: the first reverser walks on the exemption without a grant, so no span is granted both ways (`reversing_key` pairs a granted old record with an ungranted new one), and is not stood by the other's carried record once its own releases (`turning_toward`; standing it jumped its anchor 21.7 m in a back-out); an arrived follower now judges a span clear by its anchor and members, not by its unit entity's spawn position, which held a span for ever when spawned on it (`an_arrived_follower_spawned_on_a_span_releases_it_once_off`, `two_wide_blocks_reversing_on_a_span_do_not_jam`).
- 2026-12-08: `BackOut` removed, so an ungranted unit inside a span stands and its anchor never jumps off it (`an_ungranted_occupant_never_jumps`, `an_ungranted_occupant_stands_until_the_holder_passes`, `two_followers_reversing_from_past_the_deck_end_never_jump`); the closure jump is still open. A reverser's new direction holds its span against opposite requests and never waits behind a mere older waiter; two units turned toward opposite ends go in key order (`a_crosser_with_an_earlier_key_waits_for_two_reversers`, `a_crosser_held_by_a_second_span_waits_for_two_reversers`, and the existing `opposite_units_parked_at_either_end_of_a_span_do_not_deadlock`). A unit turned on a span waits for a holder with no grant only when that holder's key is earlier, as the two otherwise stood for each other for ever (`a_reverser_and_an_ungranted_occupant_going_the_other_way_do_not_deadlock`).
- 2026-12-08: no wait can cycle between a turned unit and an ungranted occupant with an earlier key: the clash holds a unit only for a strictly earlier key, so the later reverser's new direction never holds the occupant, which walks off (guards: `a_reverser_and_an_ungranted_occupant_with_an_earlier_key_both_arrive` and its later-key, holder, two-occupant and 100-a-side siblings). Open: in the 100-a-side guard an arrived occupant with a fixed goal can keep a leaving record of the span that holds nothing.
- 2026-12-08: `formation_step` margin restored. Members' positions are read as a translation (`world_translation`, bit-equal, same `WorldHash` trace) in `formation_step` and `nav_group_step`; RTX 3090, 8 threads: bench report row `formation_step` 0.437 → 0.288 ms and `nav_group_step` 0.583 → 0.447 ms, steady `formation_step` + `nav_group_step` 0.998 → 0.746 ms against the 1 ms limit. The paths added that day cost nothing measurable: 0.437 against 0.409 was run-to-run spread.
