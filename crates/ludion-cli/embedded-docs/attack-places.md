---
description: Attack places — who attacks a target now and where the rest wait, ring places, limits
---

# Attack places: a few attack, the rest wait on a ring

**Scope:** the `AttackPlaces` component on a target, the `Attacker` component on each attacker,
and the `attack_places_step` system that decides who attacks now, who waits on which ring place
and who is refused. The step decides who attacks and where the rest stand; damage, courage and
timing stay in the game. Minds come from `ludion docs ai`; walking to a place from `ludion docs nav`.

## The loop

1. **Opt in.** `Engine::builder().components(ludion::attack_places::register)` registers
   `AttackPlaces` and `Attacker`. A game that never calls it keeps its registration order and
   `WorldHash`. The types live in `ludion::attack_places`, not the prelude.
2. **Schedule** `… movers → attack_places_step → ai_levels_step → ai_tick::<M> → nav_steer`. Minds
   read this tick's result and may set a `NavGoal` to `point`, which steers the same tick; an
   `Attacker.target` a mind writes resolves on the next tick. Nothing runs the step implicitly.
3. **Author a target:** `AttackPlaces` beside its `Transform`. Check it with
   `ludion check-scene <scene>` (`L4129`).
4. **Claim:** set `Attacker.target` to the target's id. Clear it (or remove the component) to
   release; write another id to switch.
5. **Read** `state` and `point` on each attacker: walk to `point`, swing only while `attacking`.

```rust
use ludion::attack_places::{AttackState, Attacker, attack_places_step};

Engine::builder()
    .components(ludion::attack_places::register)
    .system("movers", movers)
    .system("attack_places", attack_places_step)
    .system("soldier_ai", ai_tick::<Soldier>)
```

The runnable game is `crates/ludion/examples/attack_places.rs`
(`cargo run -p ludion --example attack_places`): 24 soldiers on one hero whose limit grows from 1
to 6 while it fights alone and drops to 2 when an ally arrives, 8 soldiers on a second hero with a
fixed limit of 3, and one attacker falling with its turn passing to the earliest waiter.

## Format

`AttackPlaces` (on the target; every field optional):

| Field | Default | Range / meaning |
| --- | --- | --- |
| `limit` | `1` | attackers at once; `0` = all wait; above `ring.count` is legal (rewritten at runtime) |
| `ring.radius` | `1.5` | metres from the target, in its XZ plane; finite, `> 0`, `<= 1e6` (`L4129`) |
| `ring.count` | `8` | places on the ring, `1..=256` (`L4129`); place `i` sits at angle `TAU * i / count` from +X toward +Z |

`Attacker` (on each attacker; author `target` only, the step writes the rest, each omitted when
default):

| Field | Meaning |
| --- | --- |
| `target` | the entity to attack; none = no intent |
| `state` | `idle`, `attacking`, `waiting` (holds a place, no attack slot) or `refused` (ring full) |
| `place` | the ring index held, while `attacking` or `waiting` |
| `point` | the held place's world point, at the target's height |
| `holding` | the target this state belongs to |
| `since` | the tick the wait started (`waiting`, `refused`) or the attack was admitted (`attacking`) |

## Rules

Per target, with the effective limit `L = min(limit, ring.count)`:

- **Seat by bearing.** A refused attacker takes the free place nearest its own bearing from the
  target (ties to the lower index), so attackers do not cross the circle. Refused attackers are
  seated by `(since, id)`.
- **A held place never moves** while the attacker keeps its target, however it walks.
- **Demote at the step.** While more than `L` attack, the latest admitted (largest `(since, id)`)
  waits again, keeping its place. Lowering `limit` takes effect at the next step, never mid-tick.
- **Promote first come, first served.** While fewer than `L` attack, the waiter with the smallest
  `(since, id)` attacks, so nobody waits forever while places free.
- **Release frees.** Despawning a holder, clearing its `target` or switching target frees its
  place at the next step. A despawned target idles its attackers.
- **Each target has its own ring**; several heroes queue independently.
- **Deterministic** at any thread count and across `engine.snapshot` / `engine.restore`: the step is
  serial in ascending entity id and writes an `Attacker` only when it changes.
- **Codes:** `L4129` a ring field out of range (the scene is refused); `L4130` an `Attacker` names an
  entity without `AttackPlaces` (warned once, the attacker stays idle); `L4131` a target with
  `AttackPlaces` but no pose (warned once, its attackers stay idle).

## Gotchas

- **A pose-less target idles its attackers and they lose their queue position** (`L4131`): when it
  gets a `Transform` again they start over as new arrivals, behind everyone who waited meanwhile.
- **A `component.set` carrying only `target` clears `holding` and requeues the attacker** at the
  back, even for the same target. To re-send an `Attacker` without losing its place, write back the
  full value read with `component.get`. In-process, mutate `.target` on the stored component.
- **Shrinking `ring.count` at runtime drops holders past it** to `refused`, at the back of the queue.
- **Places are plain ring points**, with no navmesh test: a place can sit inside a wall or off a
  ledge. Project it before walking there:

```rust
if let Some(point) = attacker.point {
    let at = nav_project(world, point, "", 2.0)?.unwrap_or(point);
    world.insert(id, NavGoal { at, ..NavGoal::default() })?;
}
```

## Next

- `ludion docs ai` — the minds that read `state` and decide when to swing.
- `ludion docs nav` — `NavGoal`, `nav_project` and steering to a place.
- `ludion docs group-movement` — moving whole units before they engage.
- `ludion explain L4129`, `ludion explain L4130`, `ludion explain L4131`.
