# Plan: Agent behaviour — HFSM, timers, squads (`ludion-ai`)

> **Wave 1 shipped; `ai.describe` shipped in R14; Waves 2–3 not started.** Driven by an external game's request 0003 (an AI behaviour
> framework). Game-facing doc: `ludion docs ai`.

## Design decisions

1. **The sanctioned Rust-side form, not a DSL.** States are a Rust enum, the hierarchy a `parent` fn,
   transitions are Rust fns returning `Step`. Rust is the only Turing-complete layer (CLAUDE.md), so
   nothing here is data-driven behaviour; the request fills the "Rust-side shape is open" slot of
   `Plan/engine-gap-map.md` (see Owner rulings below).
2. **One `Machine` trait over a game enum; one generic system.** `ai_tick::<M>` runs every `Mind<M>`.
   A game registers one machine per enum with `register_machine::<M>`; nothing is a builtin, so an
   absent machine leaves the component schema snapshot, the protocol schema hash, goldens, replays and
   every `WorldHash` untouched.
3. **A hierarchy with an explicit dispatch contract.** Root-first by default (`LEAF_FIRST` opts out);
   events before update; the first non-`Stay` answer wins and applies before the next event; `Go` to an
   active state is a no-op; `Restart` re-enters; transitions exit leaf-up to the common ancestor and
   enter down, then follow `initial`. Documented as numbered rules in `ludion docs ai` and tested one by one.
4. **At most 8 transitions per agent per tick** (`L4120`): a bouncing `enter` chain stops instead of
   hanging the sim.
5. **Take, don't remove.** The agent's `Mind` and blackboard are `mem::take`n out of storage for the
   callbacks and written back after: no storage churn, no ownership dance. The cost is a documented trap:
   inside a callback they read as defaults through `cx.world`. Sends to the running agent go into the
   taken mind, never the placeholder.
6. **Gameplay time.** Timers and cooldowns store absolute `ctx.game_time` ticks, so they freeze under a
   held game and survive a snapshot restore (`GameClock` rides snapshots). Seconds convert to ticks
   rounding up after absorbing `f32` representation error (`0.3 s` at 60 Hz is 18 ticks, not 19).
7. **Ref-carrying events (W3).** `Mind<M>::inbox` is an `EntityRefCollection` (decision 16), so an event
   variant may carry `#[schemars(with = "Option<EntityRefSchema>")] body: Option<EntityId>`; scene load
   range-checks it and `scene.save`, the carry and the snapshot remap it per inbox element. An event ref
   that is not nullable is refused at registration with `L1513`: a target that despawned would refuse
   the save (`L1018`) or drop the whole `Mind` on a carry (`L3043`). A marked ref inside a blackboard
   list stays `L1392`. (Wave 1 shipped the events ref-free; decision 16 lifted that.)
8. **Squads are components.** `Group { kind }` and `GroupMember { group, role }` (the group field is a
   marked, optional, drift-safe ref). `members` scans and sorts by `(role, entity)`, so a despawned member
   leaves with no list to go stale. `Cx::broadcast` reaches the other members in that order.
9. **`ai_tick` returns on a held gameplay frame** (`!ctx.game_advanced()`): agents neither think nor time
   out while the game is frozen.
10. **Faults cross a seam.** `ludion-ai` cannot see `Diagnostics`; faults queue in the `AiFaults`
    resource (never hashed, never snapshotted, deduped per `(entity, code)`) and `ludion-engine` drains
    them through `report_faults`, the `ShapeRejection` pattern. Codes `L1510`–`L1512` (registration),
    `L4120`–`L4124` (runtime).
11. **Event delivery order falls out of ascending entity order.** A send to an agent not yet run this tick
    is seen this tick; to one already run, next tick; to oneself, next tick. Inbox capacity is 16 per
    machine (`INBOX_CAPACITY`); overflow drops the oldest and counts it in `Mind.dropped` (`L4121`).
12. **The trace is fed by `ai_tick` into an opt-in `AiTrace`.** The trace driver inserts the resource;
    `ai_tick` appends only when it is present, so the cost with tracing off is one resource lookup per
    call. It is never registered, hashed or snapshotted (the `AiFaults` pattern), and names come from
    serde (`#[serde(rename_all)]` machines trace the names their scenes use), not `Debug`.
13. **Cause vocabulary: `start`, `event:<Name>`, `update`, `chain`.** `<Name>` is the event's variant
    name (the request's spelling); the payload rides beside it in the `event` key. The per-tick channel
    is `ai_states`, not the request's `ai:states`: trace channels have no sub-channel syntax and an
    alias would be a second way (Pillar 6). The first
    transition of an event or update walk takes that cause; every later transition of the same settle,
    and one settled right after the start, is `chain`. A no-op `Go` and a capped transition record
    nothing. A tick the game held records nothing, so a held frame prints no ai lines.
14. **Live introspection rides `engine.describe`'s `ai` key**, present only when an `AiRoster` exists
    (a machine has ticked), so a world without ai describes byte-identically. **`ai.describe`** (no
    params, shipped in R14) returns the same machines typed on the wire (`ResponseBody::AiDescribe`,
    `machines: []` before any machine has ticked); the `ai` key stays, built from the same structs
    (`crates/ludion-engine/src/ai.rs::machines`). The new `Command` variant moved `replay_schema_hash`,
    which the corpus re-record absorbed.
15. **The squad scene is an engine test fixture, not a gallery scene.** The gallery is a builtin-only
    sweep (`ludion test` and `committed_scene_spelling.rs` load every `examples/gallery/*.yaml` with a
    plain `Engine::builder()`), so a scene bearing `GuardMind` fails there and a new scene owes pinned
    goldens. It lives at `crates/ludion-engine/tests/fixtures/ai-squad.yaml` beside its committed
    `ai-squad.trace.txt` (per-tick `WorldHash`) and `ai-squad.ai.jsonl` (the `ai` channel).
16. **Ref collections ride `EntityRefCollection<C>`.** One proxy marks a list (`Vec<T>`) or a string-keyed
    map (`BTreeMap<String, V>`) whose elements may hold marked entity refs at any depth. The walker reports
    them as pattern fields whose suffix holds a `/*` step, and every consumer iterates the concrete sites of
    the value in hand (`ComponentInfo::entity_ref_sites`). Per-site rules match the single field: a nullable
    dangling site becomes `null`, a non-nullable one refuses the save (`L1018`) or drops the component on carry
    (`L3043`). Nullable element refs (`Option<EntityRefSchema>`) are the drift-safe form. Any other list, map or
    tuple holding a marked ref stays `L1392`; tuples are never sanctioned.
17. **`MemberLeft` is opt-in through `GroupRoster`.** A `GroupRoster` on a group entity remembers the
    membership it last saw (`members`, in `members()` order), the departures found at the last refresh
    (`left`) and the gameplay tick of that refresh (`seen`). A record on every `Group` would move the
    squad fixture's per-tick `WorldHash`, and naming who left needs refs, not the request's count. `ai_tick`
    refreshes each roster after the held-tick early return and before the agent loop: departures are the
    previous members no longer in the group (a despawn or a retarget; a `None` entry counts), and the
    `seen` stamp makes a second machine's `ai_tick` in the same tick reuse `left`. Delivery follows, in
    ascending group id: for each departure in `left` order, the game's event goes to each current member
    with a `Mind<M>`, in `members` order, so it is handled the same tick. Joins are not reported; a fresh
    roster reports nothing. A group without a roster behaves byte-identically to before.
18. **`Machine::member_left` builds the game's event.** The defaulted trait fn
    `member_left(member: Option<EntityId>) -> Option<Self::Event>` returns `None` to send nothing. A
    `None` member is a departure seen only after a save, carry or restore nulled the dead entity.
19. **Per-agent update levels.** An `AiRate { level, period_ticks }` component on an agent gates only the
    `update` walk of every mind on it: `full` (every tick), `reduced` (every `period_ticks`, default 4),
    `group_only` (never while its `GroupMember` names a live `Group`; as `reduced` with `L4126`
    otherwise). Start, `enter`/`exit` and events run every tick (owner ruling 2026-12-05): an event is
    handled the tick it arrives. A gated agent updates when `now % p == index % p` (staggered by entity
    index, like perception's `is_due`) or once `p` ticks have passed since its last update, at most once
    per gameplay tick, so a level change neither bunches the load nor starves an agent. The stamp
    `Mind.updated` (and `Mind.rated`, the tick a rated agent was first dispatched, until its first
    update) is written only while the agent has an `AiRate` and cleared otherwise, so an unrated
    world hashes, traces and snapshots byte-identically to before. Callbacks read the gap as
    `Cx::ticks_since_update`; `Timer::expired_within` sees a deadline between two updates once.
    `period_ticks: 0` loads and runs as 1, with the `L4125` warning on the agent's first dispatch. `ai.describe` is untouched (a field
    would move the protocol schema): the level is the component; `ai_states` lines gain `level` and
    `updated` for rated agents only. What sets the levels (distance bands, focus) is not decided here; a level driver is separate work.
20. **The level driver: `AiFocus`, `AiLevels`, `ai_levels_step`.** The bands live in an `AiLevels`
    component on one director entity, every field defaulted and omitted when default, because a
    scene is the declarative text a designer tunes; a Rust-built config (as `PerceptionConfig`)
    cannot ride a scene. Heroes are `AiFocus` entities read at their sim pose, never the camera, so
    the driver stays inside hashed state. It lives in `ludion-components` and `ludion-engine`, not
    `ludion-ai`, which cannot see `Transform`, the hierarchy or `Perceiver` (the target assist
    shape: opt-in registration, never in the built-in registry). The current band is read back
    from the agent's `AiRate` (`full` near, `reduced` at `mid_period_ticks` mid, else far), so
    hysteresis needs no extra hashed state; writes happen only on change. Serial in ascending id
    with squared `f32` distances: a few heroes over 2,000 agents is cheap, below any chunking
    benefit (the bench measures it), and thread-invariant by construction. Out-of-range bands are `L4127` (the
    scene is refused); a second director is `L4128`, the lowest id drives. The copyable example is
    `crates/ludion/examples/ai_crowd_levels.rs`. The bench (`crates/ludion-engine/tests/ai_levels_bench.rs`,
    2,000 minds of 200 xorshift rounds each) measured, indicative (unpinned M5 Pro laptop, release):
    `ai_tick` 0.633 ms/tick all `full` against 0.334 ms/tick for 500 `full` + 1,000 `reduced`
    (period 4) + 500 `group_only` in 20 squads (1.89×), and `ai_levels_step` alone 0.077 ms/tick
    over 2,000 agents and two heroes; the pinned figures are owed.
21. **Steering follows the agent's `AiRate`.** `full` or absent steers every tick, unchanged;
    `reduced` and `group_only` steer at `period_ticks` (a `group_only` body still needs legs; its
    squad thinks for it, not its steering). Nav raises no `L4125`/`L4126` (those are `ai_tick`'s).
    The clock and stagger are `ai_tick`'s: `ludion_ai::rate_due` over `ctx.game_time.ticks()`, one
    rule in one place, so a goal set by a mind on its phase tick is steered that tick. The last
    gated steer is stamped in `NavSteering.steered`, written only for gated agents (cleared back to
    absent otherwise), so a world without `AiRate` hashes as before; the catch-up bounds the gap by
    the period, and an unstamped gated agent (just spawned, or switched from `full`) steers at once.
    Off-phase, a *turn wake* steers an agent whose next point (route waypoint while `following`, a
    goal walker without a route, a flow walker's target, a flyer's goal/slot/target) is within
    `arrive_radius + speed * period * dt`, so coasting never overshoots a corner or orbits the
    arrive radius; a routed walker also wakes when its route is retrying or its goal moved to
    another cell (`plan_reason`'s cell test, so a chased goal nudged within a cell does not wake it
    every tick). Two reduced avoiders at period 8 pass head-on without an avoidance wake. Off-phase agents plan nothing (no path budget, no flow field) and keep their
    velocity; they stay in the avoidance table at that velocity, so neighbours avoid them, though
    they do not avoid back until their next steer. Formation and group members steer every tick; a
    member cadence is a follow-up. Exempt: an agent with a `FormationSlot`, or whose
    `GroupMember.group` is a live entity with a `NavGroup` or `Formation` (a plain AI `Group` is
    gated). Members are coupled per tick (the rejoin stall timer, slot status read by the anchor's
    cohesion pacing and span grants, mate yields that assume reciprocal avoidance), and every coupled
    agent holds a slot once `formation_step` runs; the unit clause covers a member before it is
    slotted or a `NavGroup` unit without one. Bench (`nav_bench::crowd_steering_gated`, 500 agents,
    three in four `reduced` at period 4), indicative (unpinned M5 laptop, release, 2026-12-05):
    `nav_steer` 0.228 → 0.135 ms at one thread, 0.129 → 0.109 ms at eight; pinned figures are owed.
22. **Attack places: `AttackPlaces`, `Attacker`, `attack_places_step`** (asked for by an external game).
    A target carries `AttackPlaces { limit, ring { radius, count } }`; an attacker carries
    `Attacker { target }` plus runtime fields the step alone writes (`state`, `place`, `point`,
    `holding`, `since`), each omitted when default. Intent is the component: claim by setting
    `target`, release by clearing it or removing `Attacker`, switch by writing another id. There
    are no claim or release calls (Pillar 6, one way), and as with `GroupMember` the attacker is
    what is scanned, so a despawned holder frees its place with no bookkeeping and nothing goes
    stale; no protocol command is added and the wire schema does not move.

    Resolution, per target in ascending id, effective limit `min(limit, count)`: a new or
    switched intent starts `refused` at `since = now`; a place past `count` or doubly held is lost
    (the higher id refuses). Refused attackers, in `(since, id)` order, take the free place nearest
    their bearing (largest dot product, ties to the lower index) and wait there; a held place never
    moves while its holder walks. Over the limit, the latest admitted (largest `(since, id)`) is
    demoted to waiting, keeping its place; under it, waiters are promoted FIFO by `(since, id)`.
    Holders get the place's world point; refused attackers get none.

    Like decision 20 it lives in `ludion-components` and `ludion-engine`, not `ludion-ai`, which
    cannot see `Transform` or the hierarchy (the AiLevels shape: opt-in registration, never in the
    built-in registry). Schedule: `movers → attack_places_step → ai_levels_step → ai_tick::<M> →
    nav_steer`, so minds read the tick's results and can steer to `point` the same tick; an intent
    a mind writes resolves on the next tick. Serial, sorted, written only on change. An
    out-of-range ring is `L4129` (scene refused); an attacker naming an entity without
    `AttackPlaces` is `L4130`, once, and stays idle; a target with `AttackPlaces` but no pose is
    `L4131`, once, and its attackers go idle.

    Open question from the request: should places respect walls and other soldiers? Provisional
    **P18** (pick A): places are plain ring points with no nav coupling; a game projects an
    off-mesh point itself (`nav_project`), so the step needs no navmesh and stays a pure function of
    positions and intents.

    Bench (`cargo test -p ludion-engine --release --test it -- attack_places_bench --ignored
    --nocapture`, 2,000 moving attackers over 4 targets, rings of 16, limits cycling 2 → 8 → 4,
    churn every 100 ticks), indicative (unpinned M5 laptop, release, 2026-12-05):
    `attack_places_step` 0.066 ms/tick (serial; thread count does not apply); pinned figures are
    owed.

## Waves

- **W1 — shipped.** `ludion-ai` (`Machine`, `Step`, `Mind`, `Cx`, `ai_tick`, `register_machine`, `send`,
  `members`, `Timer`, `Cooldown`, `Group`, `GroupMember`, `AiFaults`), the engine fault drain, the
  `ludion::ai` facade module, `docs/ai.md`, `crates/ludion/examples/ai_squad.rs`.
- **W2 — shipped** (decisions 12–15). The `ai` and `ai_states` trace channels
  (`crates/ludion-ai/src/trace.rs`, `crates/ludion-engine/src/trace.rs`), the `engine.describe` `ai`
  section (`crates/ludion-engine/src/ai.rs`), the squad fixture and its committed traces, and the
  fault messages naming the entity once.
- **W3 — shipped** (decisions 7, 17, 18). Ref-carrying events with `L1513`, `GroupRoster` and
  `Machine::member_left`.

## Out of scope

- **Behaviour trees.** Trigger: a game whose HFSM visibly repeats task sequencing a tree would express.
- **Utility scoring.** Trigger: a game with agents choosing among many weighted actions.
- **Parallel evaluate/apply.** Trigger: a measured `ai_tick` cost that a profile attributes to callbacks,
  at a count a single thread cannot hold.
- **Game gameplay-time scale** (request 0011). Timers follow whatever representation 0011 gives gameplay
  time; this plan couples to it by reading `ctx.game_time` and nothing else.
- Perception (request 0001) and navigation (request 0004) are separate plans.
- **Blackboard timers via `Describe`.** Trigger: a tool needs timers without reading the blackboard
  component through `entity.get`.

## Owner rulings (2026-11-19)

- Accepted. **The sanctioned form vs `Plan/voxel-animation.md` decision 6 and `Plan/engine-gap-map.md`.** A
  data-driven state machine was rejected there as a pillar violation; this plan ships the Rust-side shape
  those documents left open. The ruling confirms that reading.
- Accepted. **No behaviour trees** (above) is a position, not a measurement.
- Accepted. **Inbox capacity 16** is a default chosen without a game's numbers.
- Accepted, built (decision 16). **An entity-ref collection type.** Sanctioning a list of entity refs touches the ref walker
  (`crates/ludion-ecs/src/entity_ref.rs`) and about ten consumer sites in `ludion-scene` (`expand.rs`,
  `validate.rs`, `instantiate.rs`) and `ludion-engine` (`collapse.rs`, `transition.rs`, `prefab_ops.rs`,
  `commands/entity.rs`): a cross-cutting subtask of its own, with request 0001's memory as the natural
  trigger. Not built here.
- Accepted, shipped in R14 (T10-C2a). **An `ai.describe` command.** It moved `replay_schema_hash`, which the
  R14 corpus re-record absorbs; `engine.describe`'s `ai` key stays beside it.
- Proposed — owner ruling owed: `MemberLeft` via an opt-in `GroupRoster` that names the member, instead of
  the request's previous-membership count on `Group`.
- Accepted. **Gallery placement of the squad scene.** A gallery scene needs a game-registered machine in the
  plain sweep, plus pinned goldens.
- Accepted. **`broadcast` excludes the sender** (`Cx::broadcast`); the free `members` lists everyone. A game that
  wants the sender included sends to itself explicitly.

## Status

- **W1 shipped** (an external game's request 0003): the crate and its unit tests (dispatch contract, timers to
  the exact tick, groups, registration refusals), the engine drain, `docs/ai.md`, an engine test
  (`crates/ludion-engine/tests/ai.rs`: squad on a toy machine, expected states on expected ticks,
  two-run `WorldHash` identity, snapshot/restore mid-timer). No pinned artifact moved.
- **Entity-ref collection shipped** (decision 16; an external game's request 0003): `EntityRefCollection<C>`, pattern
  fields with `/*`, `ComponentInfo::entity_ref_sites` in the scene range check, save remap, carry remap, prefab
  ops and snapshot. No builtin adopts it yet; no pinned artifact moved.
- **W2 shipped** (an external game's request 0003): `AiTrace`/`AiRoster` in `ludion-ai`, the `ai`/`ai_states`
  channels in `ludion trace` and a game's `--trace`, the `engine.describe` `ai` key, the squad fixture
  (`crates/ludion-engine/tests/fixtures/ai-squad.{yaml,trace.txt,ai.jsonl}`; blessed on the pinned
  Windows box, the M4 must reproduce both byte-identically), `ludion-ai` trace tests, `docs/ai.md`
  Tracing and describe. Deviations from the request: no `ai.describe` command and no gallery scene
  (decisions 14, 15; both ruled by the owner 2026-11-19). No pinned artifact moved.
- **W3 shipped** (an external game's request 0003): `Mind<M>::inbox` adopts `EntityRefCollection`; `L1513` for a
  non-nullable event ref; `GroupRoster` with the refresh and delivery in `ai_tick`; `Machine::member_left`;
  tests in `crates/ludion-ai/tests/machine.rs` and `crates/ludion-engine/tests/ai.rs` (save/reload,
  snapshot/restore); `docs/ai.md`; the `ai_squad` example. Deviation from the request: a roster naming the
  member, opt-in, instead of a count on `Group` (decision 17). The ai-squad fixture and every pinned
  artifact are unmoved. A roster stamped at tick 0 is not refreshed until tick 1 (`seen` defaults to 0).
- M4 (2026-11-22, Lore 2449 verified on the pinned Apple M4): the ai-squad fixture matches its committed `WorldHash` trace on the M4.
- **Steer cadence shipped** (decision 21; an external game's request 0011): `nav_steer` gates rated agents by
  `ludion_ai::rate_due` with a turn wake, `NavSteering.steered`, members exempt; tests in
  `crates/ludion-engine/tests/nav_cadence.rs`, the ignored `crowd_steering_gated` bench. Component
  schema snapshot additive; no replay, golden, protocol schema or budget moved.
- **Attack places shipped** (decision 22; asked for by an external game): `attack_places_step` over
  `AttackPlaces` and `Attacker`, `L4129`–`L4131`; tests in `crates/ludion-engine/tests/attack_places.rs`
  and the `attack_places` example with its test (`crates/ludion/tests/attack_places.rs`: limits held,
  raised and lowered, a fallen attacker's turn passing FIFO, independent targets, identical traces at
  1 and 8 threads and across a restore), `ludion docs attack-places`, the ignored
  `attack_places_bench`. No replay, golden, protocol schema or budget moved.
