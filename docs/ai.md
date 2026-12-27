---
description: Agent behaviour in Rust: a hierarchical state machine over your enum, timers, squads, events
---

# AI behaviour (`ludion::ai`)

**Scope:** giving agents (guards, drones, bosses) states, transitions, timers and a squad to talk to.
States are a Rust enum and every callback is Rust; there is no behaviour DSL. For the clock timers
read see `ludion docs game-clock`; for registering components, `ludion docs components`.

## The loop

1. Write an enum that `impl Machine` (the hierarchy is its `parent` fn, the callbacks are plain fns).
2. Register it once: `EngineBuilder::components(|r| ludion::ai::register_machine::<Guard>(r))`, plus
   your blackboard type if it is not `()`. This registers `GuardMind`, `Group`, `GroupMember`, `GroupRoster` and `AiRate`.
3. Schedule `ai_tick::<Guard>` once: `.system("guard_ai", ludion::ai::ai_tick::<Guard>)`, after the
   systems that `send` events and before the ones that read the state.
4. Give entities `GuardMind: {}` (starts at `ROOT`) or `GuardMind: { state: Alert }`.

Registration refuses a malformed machine: `L1512` (`ALL` empty, no `ROOT`, repeats), `L1510` (a
parent chain that misses `ROOT`), `L1511` (`initial(s)` not a child of `s`).

## Format

| Piece | Notes |
| --- | --- |
| `Mind<M>` (`{NAME}Mind`) | `state` (authored start, any level; at runtime the active leaf); `entered` ticks root→leaf (runtime); `inbox`; `dropped` |
| `Machine::Blackboard` | per-agent component, `Default`; `()` stores nothing |
| `Machine::Event` | what `send` carries; an entity ref in it must be `Option<EntityId>` (see Rules) |
| `Step` | `Stay`, `Go(s)`, `Restart(s)` |
| `Timer { deadline }` | one-shot, gameplay ticks; `start(ctx, secs)`, `expired`, `just_expired`, `expired_within`, `remaining` |
| `Cooldown { ready_at }` | reusable gate; `trigger(ctx, secs)`, `ready` |
| `Group { kind }`, `GroupMember { group, role }` | squads; `members(world, group)` sorts by `(role, entity)` |
| `AiRate { level, period_ticks }` | update level: `full` (default), `reduced`, `group_only`; period 4 (see Update levels) |
| `GroupRoster` | opt-in on a group entity: remembers the membership so departures reach the rest (`Machine::member_left`) |

Consts: `LEAF_FIRST` (default root first), `INBOX_CAPACITY` (16).

## The dispatch contract

`ai_tick` runs every tick gameplay time moves and returns at once on a held one; under a
`GameClock::scale`, integrate `ctx.game_dt` in callbacks. Per agent, in ascending entity order:

1. **Start.** No `entered` stamp: enter `ROOT` down to the authored `state`, then follow `initial`. A
   `state` outside `ALL` is `L4124` and starts at `ROOT`.
2. **Events.** The inbox is taken; each event, in arrival order, is offered to the active path (root
   first, or leaf first with `LEAF_FIRST`) through `on_event`. The first non-`Stay` applies before the
   next event.
3. **Update.** The same walk with `update`.
4. **Transition.** `Go(t)` on an already-active `t` does nothing. Otherwise exit leaf-up to the common
   ancestor, enter down to `t`, follow `initial`. `Restart(t)` exits through `t` and re-enters it
   (a plain `Go` when `t` is inactive). `cx.go(t)` in `enter`/`exit` chains after the transition. More
   than 8 transitions in a tick is `L4120`: the agent holds its state until the next tick.
5. **Sends.** To yourself: next tick. To an agent not yet run this tick: this tick; already run: next
   tick. `broadcast` reaches the other members, in `(role, entity)` order; the free `send::<M>` is for
   systems such as perception. A full inbox drops the oldest (`L4121`); a target with no mind is
   `L4123`; a dead or group-less `GroupMember.group` is `L4122`.

Agents spawned during a tick start on the next one.

## MemberLeft

Add `GroupRoster: {}` to a group entity and, each gameplay tick before the agents run, the departures
(a member despawned, or its `GroupMember.group` changed) go to the remaining members: for each one, in
the order the roster last listed it, `Machine::member_left(member)` builds the game's event, and every
remaining member with this machine receives it in `(role, entity)` order, handled that same tick. `None`
sends nothing. The argument is `None` when the member was despawned across a save, a carry or a restore
before the departure was seen. Joins are not reported, and a fresh roster (empty) reports nothing. Two
machines on one group share one refresh per tick. A group without `GroupRoster` behaves as before.

## Update levels

`AiRate: { level: reduced, period_ticks: 4 }` on an agent gates only the `update` walk of every mind on
it; start, `enter`/`exit` and events run every tick (an event is handled the tick it arrives).

- `full` (or no `AiRate`): every tick, as before. `reduced`: on the ticks where
  `now % period_ticks == entity index % period_ticks` (staggered), or as soon as `period_ticks` have
  passed since the last update, so a level change never starves an agent; at most once per gameplay
  tick. `group_only`: never while its `GroupMember.group` is a live `Group` (the group entity's own
  mind runs as usual); without one it runs as `reduced` and raises `L4126` (a `GroupMember` naming a
  dead group raises only `L4122`).
- An unstarted mind starts on its first tick at every level; its first `reduced` update waits for its phase.
- A level written by an earlier system applies this tick; one written from a callback, the next.
- `cx.ticks_since_update()` is the gap since the last update (1 at full rate): integrate over it.
  Before a rated agent's first update it counts from the tick it was first dispatched with its
  `AiRate`, inclusive (a reduced agent rated at tick 0 that first updates at 3 sees 4).
  `timer.expired_within(cx.ctx, cx.ticks_since_update())` sees a deadline that fell between two
  updates exactly once. `Timer::expired` and `Cooldown::ready` are level tests and never miss one.
- `period_ticks: 0` loads and runs as 1, with the `L4125` warning on the agent's first dispatch.
- `nav_steer` steers a rated agent at the same cadence; `ludion docs nav`.
- `Mind.updated` (the tick of the last update) and `Mind.rated` (the tick it was first dispatched
  rated, until its first update) are written only while the agent has an `AiRate`, so an unrated
  world hashes as before. Describe shows no level: read the `AiRate` component.

### Level driver

`ludion::ai_levels` writes every agent's `AiRate` from its distance to the nearest hero. Register it
(`.components(ludion::ai_levels::register)`), mark each hero `AiFocus: {}` (a sim entity with a pose,
never the camera) and put one director in the scene:

```yaml
AiLevels:              # every field optional; defaults shown
  near_m: 20
  mid_m: 60
  hysteresis_m: 4
  mid_period_ticks: 4
  far_period_ticks: 8
  perceiver_period_ticks: [1, 4, 8]   # optional, absent by default: near, mid, far
```

- Bands (3D distance to the nearest `AiFocus`): under `near_m` → `full`; under `mid_m` → `reduced`
  at `mid_period_ticks`; beyond → `group_only` for a member of a live `Group`, else `reduced` at
  `far_period_ticks`. `full` and `group_only` keep the agent's own `period_ticks`. No hero: all far.
- Hysteresis: a band is entered only inside its edge and left only `hysteresis_m` past it, so an
  agent on an edge never flaps (a huge `hysteresis_m` pins agents in the band they reached). The
  current band is read back from the `AiRate` (`reduced` at `mid_period_ticks` is mid), so the
  driver keeps no state; when `mid_period_ticks == far_period_ticks`, mid and far look the same for
  a non-member, which is harmless — allowed only without `perceiver_period_ticks` (with it,
  `L4127`: the `Perceiver` period would flap).
- Schedule `… movers → ai_levels_step → ai_tick::<M>`: a band change applies the same tick.
- With `perceiver_period_ticks`, the band also writes the agent's `Perceiver.period_ticks`.
- Writes happen only on change. A world without `AiLevels` is untouched. An out-of-range field
  (including `near_m`/`mid_m` above 1e6) is `L4127` (the scene is refused); a second `AiLevels`
  is `L4128` (warning, once; the lowest id drives).
- Run it: `cargo run -p ludion --example ai_crowd_levels` (two heroes cross 196 soldiers). The
  bench: `cargo test -p ludion-engine --release --test it -- ai_levels_bench --ignored --nocapture`.

## Rules

- **Time is gameplay time.** `Timer`, `Cooldown`, `Cx::time_in` read `ctx.game_time`; they freeze
  while the game holds, and the absolute deadlines survive a snapshot restore. They count whole
  gameplay frames: under a time scale `just_expired` still fires once, on the crossing tick.
- **Event refs are nullable.** An event may carry an entity ref written `Option<EntityId>` with
  `#[schemars(with = "Option<EntityRefSchema>")]`; a scene save, a carry and a snapshot remap it per
  inbox element, and a target that is gone reads `None`. A ref that is not an `Option` is `L1513` at
  registration. A marked ref inside a blackboard *list* is still `L1392`.
- **The take-out trap.** Inside a callback the agent's own `Mind` and blackboard are out of the world
  (they read as defaults through `cx.world`): use `cx.bb`, `cx.send`, `cx.go`. Reading *other* agents
  through `cx.world` is fine.
- **A panic in a callback** leaves the agent its `Mind` and blackboard as the callback had left them, so a
  blackboard may be half changed, and the agents after it did not run. Inbox events are lost only if the panic
  came after the inbox was taken: that tick's events not yet handled go, while a panic in the first start keeps
  them. An interrupted transition is not resumed, so a target it had not reached is lost (a sibling, a deeper
  `Go` target, or on a first start a deeper authored `state`): the next tick goes on down the `initial` chain,
  and a state with children but no `initial` keeps the agent there. An `enter` that panicked does not run again.
  A panic in `exit` leaves the state active, so its `exit` runs again at the next transition that leaves it.
- Everything sim-side is deterministic: no wall clock, no `HashMap`, no randomness except the world RNG.

## Example

```rust
use ludion::ai::{Cx, Machine, Step, Timer};
use ludion::prelude::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
enum Guard { Root, Patrol, Investigate }

#[derive(Default, Clone, Serialize, Deserialize, JsonSchema)]
struct Memory { timer: Timer }

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
enum Heard { Noise }

impl Machine for Guard {
    type Blackboard = Memory;
    type Event = Heard;
    const NAME: &'static str = "Guard";
    const ROOT: Self = Guard::Root;
    const ALL: &'static [Self] = &[Guard::Root, Guard::Patrol, Guard::Investigate];
    fn parent(s: Self) -> Option<Self> { (s != Guard::Root).then_some(Guard::Root) }
    fn initial(s: Self) -> Option<Self> { (s == Guard::Root).then_some(Guard::Patrol) }
    fn enter(cx: &mut Cx<'_, Self>, s: Self) {
        if s == Guard::Investigate {
            cx.bb.timer.start(cx.ctx, 2.0);
            if let Some(squad) = cx.group { cx.broadcast(squad, &Heard::Noise); }
        }
    }
    fn on_event(_: &mut Cx<'_, Self>, s: Self, _: &Heard) -> Step<Self> {
        if s == Guard::Patrol { Step::Go(Guard::Investigate) } else { Step::Stay }
    }
    fn update(cx: &mut Cx<'_, Self>, s: Self) -> Step<Self> {
        if s == Guard::Investigate && cx.bb.timer.expired(cx.ctx) { Step::Go(Guard::Patrol) } else { Step::Stay }
    }
}
// builder: .components(|r| { ludion::ai::register_machine::<Guard>(r)?; r.register::<Memory>("Memory") })
//          .system("guard_ai", ludion::ai::ai_tick::<Guard>)
```

## Tracing and describe

`ludion trace --scene <FILE> --frames <N> --channels ai,ai_states` (or a game's `--trace`, or
`ludion_engine::trace_with` in a test; `ludion docs verify-loop`) prints two channels, one JSON line each:

```
{"channel":"ai","tick":10,"entity":"leader","machine":"Guard","from":["Root","Patrol"],"to":["Root","Investigate"],"cause":"event:Noise","event":"Noise"}
{"channel":"ai_states","tick":10,"entity":"leader","machine":"Guard","path":["Root","Investigate"]}
```

An agent with an `AiRate` adds `"level":"reduced","updated":false` to its `ai_states` lines (`updated`:
whether its update walk ran that tick).

- `ai`: one line per transition, `from`/`to` the active path (empty `from` for a start; `from == to`
  for a `Restart`). `cause` is `start`, `event:<Name>` (the variant name; `event` holds the payload as
  JSON), `update`, or `chain` (a `cx.go` from `enter`/`exit`, or a transition after the start). A no-op `Go` and a capped
  transition print nothing. `ai_states`: one line per agent per tick it ran.
- A tick the game held (paused, scale zero) prints no ai lines. `tick` is the frame the tick ran as.
  State and event names are serde names, so `#[serde(rename_all)]` shows in the trace.
- Tracing never moves the `WorldHash`. Lines run machines in schedule order, agents ascending.

`engine.describe` gains an `ai` key once a machine has ticked (absent otherwise):
`{"machines":[{machine, component, root, leaf_first, inbox_capacity, game_tick, states:[{state, parent,
initial}], agents:[{entity, name, path, entered, ticks_in, inbox, dropped}]}]}`. `ticks_in[i]` is
`game_tick - entered[i]`.

`ai.describe` (no params) returns the same list as `{"kind":"ai_describe","machines":[...]}`, typed on
the wire; `machines` is `[]` while no machine has ticked.

## Gotchas

- Register the blackboard yourself; `register_machine` registers only the mind and the squad
  components. An unregistered blackboard works but is not hashed or snapshotted.
- A faulting agent keeps running; faults arrive as diagnostics (`L4120`–`L4126`), once per entity.
- A `reduced` callback that tests `timer.just_expired` misses deadlines between updates: use
  `expired_within` with `ticks_since_update`.

## Next

`ludion docs game-clock`, `ludion docs components`, `ludion explain L4120`.

`ludion docs formations` — a `Group` as a formation unit, its members walking to slots.

`ludion docs group-movement` — a formed unit routed to a goal as one, through chokepoints.

`ludion docs attack-places` — who attacks a target now and where the rest wait on its ring.
