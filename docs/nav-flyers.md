---
description: Flying NavAgents — seek, pursue, flee, orbit, 3D or planar avoidance, feeding ThrustMotor
---

# Flyers: steering behaviours and avoidance

**Scope:** a `NavAgent` with `flying: true`: what it heads for, how it avoids, and how its velocity reaches a body. Walkers, grids, goals and routes are `ludion docs nav`; the body that flies is `ludion docs thrust-motor`.

## The loop

1. Author the flyer (below) and run `ludion check-scene <scene>`.
2. Schedule `spatial3d_rebuild → nav_steer → your mover`. A flyer needs no `.nav(..)` and no `nav_update`.
3. Observe: `<game> --trace 120 --channels nav_states,thrust`; `<game> --window --debug-draw thrust`.
4. The worked example, a pursuer going round a pillar: `cargo run -p ludion --example nav_flyers`.

## Format

`NavSteering.velocity` is the whole output. The other `NavAgent` fields are in `ludion docs components`.

| Field | Default | Valid | For a flyer |
| --- | --- | --- | --- |
| `behaviour` | `seek` | `seek`, `arrive`, `pursue`, `flee`, `evade`, `orbit` | see Behaviours |
| `target_entity` | none | another entity (`L1017` when it names the agent) | read by `pursue`, `evade`, `orbit` |
| `slow_radius` | `4` | finite, `>= 0` (`L1340`) | where `arrive` starts slowing |
| `orbit_radius` | `4` | finite, `>= 0` (`L1340`) | the circle `orbit` holds |
| `orbit_sense` | `ccw` | `ccw`, `cw` | seen from +Y, or +Z in an `xy` plane |
| `turn_rate_deg` | none | `> 0` (`L1340`) | cap on how fast the requested direction turns |
| `speed` | `4` | finite, `>= 0` (`L1340`) | the cap in 3D, or in the plane |
| `arrive_radius` | `0.5` | finite, `>= 0` (`L1340`) | `seek` and `arrive` stop; `pursue` holds station |
| `avoidance.radius` | none | `> 0`, **required** (`L1528`) | a flyer has no class to take it from |

A pursuing, avoiding flyer (`target_entity` is the target's position in the scene's entity list):

```yaml
      SpatialVolume:
        layers: 2
      NavAgent:
        flying: true
        behaviour: pursue
        target_entity:
          index: 1
          generation: 0
        speed: 5.0
        arrive_radius: 1.5
        turn_rate_deg: 180.0
        neighbor_layers: 2
        avoidance:
          radius: 0.5
```

## Rules

- **Flyers never read the grid** and work with no `Nav` at all. `class` is ignored.
- **The aim** is `NavGoal.at`, else `FormationSlot.at`, else for `pursue`/`evade`/`orbit` the world position of a live `target_entity`, else `target`. `seek`, `arrive` and `flee` ignore `target_entity`. A `NavGoal` gives a flyer no route: its `at` is only the aim.

### Behaviours

| `behaviour` | velocity |
| --- | --- |
| `seek` | full speed at the aim, zero inside `arrive_radius` |
| `arrive` | slows from `slow_radius` to zero at `arrive_radius` |
| `pursue` | full speed at where the target will be; inside `arrive_radius` it matches the target's velocity |
| `flee` | full speed away from the aim |
| `evade` | full speed away from where the target will be |
| `orbit` | circles the aim at `orbit_radius`, moving with it |

- **Prediction:** the target's velocity is its motion between two steers (zero on first sight, and for an aim that is not a `target_entity`). The lead time is `distance / (speed + |target velocity|)`, uncapped.
- **A lost target** (none, despawned, or itself when set at runtime) has no diagnostic: `pursue` seeks the `target` point, `orbit` circles it, `evade` holds still.
- **`flee` and `evade` have no range and never stop on their own**: the game switches the `behaviour`.
- **Planar or 3D:** a flyer whose own `ThrustMotor` has a `plane` steers in that plane, with zero velocity across it, and measures distances in it. One with no motor or no plane steers in free 3D. `orbit` turns about +Y in 3D, about the plane's normal when planar.
- **`turn_rate_deg` bounds the requested direction only**, against the last `NavSteering.velocity` (none from a standstill). The motor turns the body at its own rate.
- **Separation or avoidance:** without `avoidance` the flyer adds the separation push to its behaviour (`neighbor_layers`, `separation_*`, `ludion docs components`). With it, ORCA replaces separation.

## Avoidance

`NavAgent.avoidance` (`radius`, `horizon_s` 1.5, `max_neighbors` 6, `priority` 0) turns the behaviour's velocity into an ORCA velocity, capped at `speed`.

- **Space:** free 3D, or 2D in the motor's plane, ignoring what is off the plane by more than the summed radii.
- **Neighbours** are flying agents whose `SpatialVolume` layer is in `neighbor_layers`, at their `avoidance.radius` (a flyer without `avoidance` is a point that others dodge fully). Only flying agents count toward `max_neighbors`, and a planar flyer's off-plane neighbours count for nothing, slots included. `priority` shares the avoidance as for walkers: `ludion docs nav` §Avoidance. **Walkers and flyers never avoid each other.**
- **Obstacles:** a `NavObstacle` is avoided with full responsibility, in 3D. Its state lags one tick: run its mover after `nav_steer`.
- **Static colliders:** the flyer casts a sphere of its radius `speed × horizon_s` ahead, along the wanted and the current velocity, and does not close on a face sooner than `horizon_s`. Only static colliders count, its own excluded, as of the last completed physics step; this needs a `physics:` block.
- **Blocked:** it turns in 15° steps, up to 105°, to a clear line, else it stops at the face. Cost: one or two casts per tick, up to 14 more while blocked.
- **A free flyer turns about +Y only,** and only when blocked: going over or under an obstacle is not tried.
- **Limits:** concave pockets are not guaranteed, and a planar flyer ignores floors and ceilings.
- **`turn_rate_deg` wins over avoidance:** a flyer with a slow turn can clip what it would otherwise miss.

## Feeding the thrust motor

Register the mover after `nav_steer`; a builder `.system(..)` runs before the physics step.

```rust
fn mover(world: &mut World, _ctx: &SystemCtx) {
    let mut bodies: Vec<_> = world
        .query_ids::<(&NavSteering, &ThrustMotor)>()
        .map(|(id, (steering, _))| (id, steering.velocity))
        .collect();
    bodies.sort_by_key(|(id, _)| *id);
    for (id, velocity) in bodies {
        let intent = ThrustIntent {
            linear: ThrustLinear::Velocity(velocity),
            turn: ThrustTurn::Face { direction: velocity, up: Some([0.0, 1.0, 0.0]) },
        };
        let _ = move_thrust(world, id, intent); // `NoPhysicsWorld` on the world's first tick
    }
}
```

`strafe_acceleration` and `lift_acceleration` default to 0, and an axis with no thrust cannot reach the velocity: turn the nose to it (`Face`, as above) or give the motor strafe and lift thrust.

## Tracing and debug draw

- `nav_states` prints `"mode":"fly"` per flyer per tick, with `position` and the steering `velocity`. Its `goal` is the `NavGoal` point, else `target`: **not** the predicted pursuit point, nor the `target_entity`.
- The `nav` debug view draws the grid and routes, nothing for flyers. `--debug-draw thrust` and the `thrust` channel show the body (`ludion docs thrust-motor` §Seeing it).

## Diagnostics

| code | cause | fix |
| --- | --- | --- |
| `L1340` | a negative or non-finite field, a `turn_rate_deg` of 0, too many separation neighbours | the pointer names it |
| `L1528` | `avoidance` with no `radius`, a `radius` or `horizon_s` not above 0, `max_neighbors` outside 1 to 16 | write them |
| `L1529` | a walker has `behaviour` (not `seek`), `target_entity` or `turn_rate_deg`: refused at load in a scene or file; inserted from code, reported once and it walks as `seek` | set `flying: true` |
| `L1017` | a scene `target_entity` names the agent itself | name another entity |
| `L1792` | a `ThrustMotor` with no `physics:` block | `physics:` with `space: free` |

## Gotchas

- `nav_steer` sees neighbours through the spatial index: a flyer with no `SpatialVolume` is invisible to the others, and `spatial3d::rebuild` must run first.
- A flyer moved by writing its `Transform` passes through walls: `nav_steer` only steers. A motor stops it.

## Next

- `ludion docs nav` — walkers, goals, avoidance priority and obstacles, update rates.
- `ludion docs thrust-motor` — the body; `ludion docs thrust-motor-recipes` — level flight.
- `ludion docs formations` — flying members seek their slots.
- `ludion docs spatial-3d` — the index neighbours come from.
