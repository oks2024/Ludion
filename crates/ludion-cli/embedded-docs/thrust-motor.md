---
description: The thrust motor — ThrustMotor, move_thrust, contacts, colliders per ground, towed loads
---

# Thrust motor

**Scope:** hovering, flying, floating or drifting bodies: thrust, drag, grip and turn rates on a kinematic collider, with no ground contact needed. A walking, jumping character is `ludion docs motor`. The sprung plane and the `MotorLean` banking pivot are `ludion docs thrust-motor-pivot`; short patterns are `ludion docs thrust-motor-recipes`.

## The loop

1. Author `ThrustMotor` on a root entity with a kinematic, non-sensor `Collider` (sphere, box, capsule, cylinder, convex or compound) in a scene with a `physics:` block.
2. `ludion check-scene <scene>` (L1790–L1796 below).
3. Call `move_thrust(world, body, intent)` once per body per tick from a system registered before the physics systems (a builder `.system(..)` is). The world's first tick returns `ThrustError::NoPhysicsWorld`.
4. Assert on the `ThrustReport` in a game test, or print it: `<game> --trace 120 --channels thrust`.
5. Look: `<game> --window --debug-draw thrust`.

The worked example, three tunings with their steering, is `cargo run -p ludion-testkit --example thrust_motor`; its doc comment gives the command with the scene.

## Minimal scene and driver

```yaml
format: 1
name: thrust
seed: 1
physics:
  space: free
entities:
  - name: camera
    components:
      Transform:
        translation:
          - 0.0
          - 20.0
          - 20.0
        rotation:
          - -45.0
          - 0.0
          - 0.0
      Camera:
        projection:
          type: perspective
          fov_y_deg: 45.0
  - name: sun
    components:
      Transform: {}
      DirectionalLight:
        direction:
          - 0.5
          - -0.8
          - -0.35
  - name: body
    components:
      Transform:
        translation:
          - 0.0
          - 0.5
          - 0.0
      Collider:
        shape:
          box:
            half_extents:
              - 0.6
              - 0.3
              - 1.2
        body: kinematic
      ThrustMotor:
        max_speed: 12.0
        acceleration: 10.0
        grip: 4.0
  - name: body-mesh
    components:
      Parent:
        index: 2
        generation: 0
      Transform:
        scale:
          - 1.2
          - 0.6
          - 2.4
      Mesh:
        shape: cube
        color:
          - 0.85
          - 0.35
          - 0.02
          - 1.0
```

```rust
use ludion::prelude::*;

/// Full thrust and a gentle left turn for every thrust body.
fn cruise(world: &mut World, _ctx: &SystemCtx) {
    let mut bodies: Vec<EntityId> = world
        .query_ids::<(&ThrustMotor,)>()
        .map(|(id, _)| id)
        .collect();
    bodies.sort();
    for body in bodies {
        let intent = ThrustIntent {
            linear: ThrustLinear::Axes { forward: 1.0, right: 0.0, up: 0.0 },
            turn: ThrustTurn::Rates { pitch: 0.0, yaw: 0.3, roll: 0.0 },
        };
        // The world's first tick returns `NoPhysicsWorld`.
        let _ = move_thrust(world, body, intent);
    }
}

fn main() -> std::process::ExitCode {
    ludion::run(
        Engine::builder()
            .system("cruise", cruise)
            .query::<(&Transform,)>(),
    )
}
```

## Tunables

| field | default | valid | changes |
| --- | --- | --- | --- |
| `max_speed` (m/s) | 20 | >= 0 | speed cap; a speed above it bleeds off, never snaps |
| `acceleration` (m/s²) | 20 | >= 0 | thrust forward and reverse |
| `strafe_acceleration` | 0 | >= 0 | thrust sideways; 0 = no sidestep |
| `lift_acceleration` | 0 | >= 0 | thrust up and down |
| `drag` (1/s) | 0.5 | >= 0 | decay of the velocity on every axis |
| `grip` (1/s) | 2 | >= 0 | extra decay sideways and up: high follows the nose, 0 drifts |
| `turn_rate_deg` (deg/s) | 120 | >= 0 | turn rate at full intent |
| `turn_acceleration_deg` | none | > 0 | how fast the turn rate builds; none = at once |
| `plane` | none | | `ludion docs thrust-motor-pivot` |
| `collision` | `slide` | `slide`, `stop`, `bounce` with `restitution` 0..=1 | the answer to a contact |
| `skin_width` (m) | 0.01 | > 0 | gap kept to obstacles |

Every number is finite (L1790). Tunables are live: write the component for a boost or a damaged engine.

## Intents, axes and speed

Forward is local `-Z`, right `+X`, up `+Y`. `ThrustIntent::default()` coasts and holds the heading.
A `plane` on the motor also makes a flying `NavAgent`'s steering planar (`ludion docs nav-flyers`).

- `ThrustLinear::Axes { forward, right, up }`: throttle per body axis, clamped to -1..1.
- `ThrustLinear::Velocity(v)`: a world velocity to reach and hold (`NavSteering.velocity` fits as is). An axis with no thrust cannot reach it.
- `ThrustTurn::Rates { pitch, yaw, roll }`: fractions of `turn_rate_deg`; longer than 1 is shortened. Positive is nose up, nose left, left side down.
- `ThrustTurn::Face { direction, up }`: turn the nose to a world direction without overshoot, and lean the body's up toward `up`. A zero `direction` holds the heading and ignores `up`: a tilted body stays tilted (to level it, see the recipes).

A tick turns first, then applies thrust, drag and grip along the new axes, then the cap, then moves. **Terminal speed** under constant thrust is `min(max_speed, a / k)`, with `k = drag` forward and `drag + grip` sideways and up (`max_speed` when `k` is 0).

The velocity is the entity's `Velocity` (world m/s and rad/s). Write it to launch or knock back the body; it is inserted when absent. **After a contact** the speed is at most the largest of the speed before it, `max_speed` and the surface speed of an obstacle moving into the body. A launch pad writes `Velocity`; a bounce cannot launch.

## Contacts and the report

The motor pushes out of overlap, then sweeps up to six hits a tick. `slide` keeps the motion along the surface, `stop` loses it and ends the tick, `bounce` returns the closing speed times `restitution` (a slow closing slides). `ThrustReport` has `velocity`, `angular_velocity`, `speed`, `moved`, `contacts` (`entity`, `point`, `normal`, `impact_speed`, `surface`), `stuck` (overlapped with no clear pose: it keeps its pose and can thrust out, not in) and `turn_blocked` (the turn was undone because its end pose overlapped). A game reads the return value.

- A sliding body touches in pulses: up to about 0.1 s can pass between contacts at light pressure. Hold a scrape for 0.15 s of game time after the last contact, and deal damage from `impact_speed` above a threshold, never per contact tick.
- A rigid prop free to move does not block: it is reported and the physics step pushes it. A pinned prop blocks. Sensors never block; layers apply (`ludion docs collision-layers`).
- Colliders below the body in the hierarchy are ignored, at any depth.
- Nearly parallel walls (within about 8°) stop a body only where the gap narrows ahead. A wedge just past that can bring it to about 7 times the closing wall's speed in one tick, within `max_speed`.
- With `max_speed` near 0 a closing wall can overrun the body, which then reads `stuck`.
- A body crushed between closing walls reads `stuck`: the walls move on into it and nothing holds it between them. It may still slide along the gap.
- A turn is tested at its end pose only: a long, fast-turning body can pass a thin obstacle.

## Which collider on which ground

- **Box, cylinder and convex obstacles, and compounds made of them:** seams between abutting pieces do not slow a body. A step of 1.2 cm or more blocks; a lip under one skin (1 cm) may pass. At 50 km pieces can sit 3.9 mm out of line and are not covered. Cylinder bodies still snag rarely on box floors (4 of 6000 one-second runs); box, sphere and capsule bodies avoid it.
- **Terrain, heightfields and level meshes:** give the body a **sphere or capsule** (upright or lying). Their triangle seams can catch a flat-sided body.

| on terrain or mesh | flat ground | rolling ground (to about 9°) |
| --- | --- | --- |
| sphere, capsule | 0 catches | 2 of 3600 runs, honest losses of 7–8 % |
| cylinder | under 0.2 % | about 3 % |
| compound | under 0.2 % | about 1 % |
| box | under 0.2 % | about 0.05 % |

The rates are per run of 60 ticks (1 s at 60 Hz) at 2 to 40 m/s; a catch is a run losing over 5 % of its speed. Not measured: steeper ground, slivers, unwelded meshes, 50 km, `stop`, compounds of capsules.

## Moving bodies and towed loads

Each body sees the others where the last physics step left them, so call order does not change the result.

- A kinematic obstacle pushes the body. Another `ThrustMotor` or a `CharacterMotor` stops it and never pushes it. A collider below another motor can still push a resting body out of overlap, carrying it at velocity 0.
- An obstacle moving more than half the body's extent in one tick can pass a body at rest; crossing paths may overlap briefly.
- A platform lifts a motor but does not carry it sideways or down.
- A contact with an approaching body can be reported, and speed lost, up to one tick early (no test covers it).

**Towed load:** a rigid body on a `Joint` whose `a` is the motor body (`ludion docs physics-joints`). It follows (anchor error at most 2.1 mm up to 23.5 m/s) and never slows the motor, whatever its mass: for a heavy tow, lower `acceleration` and `max_speed`. A load the motor touches is an ordinary prop, named in `contacts`. In zero gravity it swings, and decays slowly (still over 1 m/s after 55 s).

A joint to **any** kinematic body without `break_impulse` drags its load through static walls. With one, the joint breaks and the load stays outside, sinking up to 0.25 m into the face. Start at 20 per kg of load: at 10 m/s head-on, normal towing needs up to 5.8 per kg and the joint still breaks in time up to about 400 per kg. Glancing hits and faster snags are not measured.

## Far from the origin and slow clocks

- The move an `f32` position drops (3.9 mm at 50 km) is kept in `ThrustMotorState` and added back, so a slow body keeps its speed. Keep `skin_width` >= 0.01 when the world reaches 50 km.
- Tens of km out with the clock scaled near 0.01, one position step of a moving obstacle reads as tens of m/s: moving obstacles there need a near-normal clock.
- A held clock (`ludion docs game-clock`) writes nothing and reports the current velocity.

## Seeing it

`--debug-draw thrust` (`ludion docs debug-draw`) draws each body moved last tick: its collider green (free), orange (contact) or red (`stuck`), velocity blue (0.25 s of travel), heading white, contacts magenta, the plane cyan and spring limits yellow.

The `thrust` trace channel (`ludion docs verify-loop`) prints one line per `ThrustMotor` per tick: `tick`, `entity`, `position`, `forward`, `up`, `offset` (with a `plane`), the report's fields when `move_thrust` succeeded, and `leans` (`entity`, `roll_deg`, `pitch_deg`).

## Diagnostics

| code | cause | fix |
| --- | --- | --- |
| L1790 | a `ThrustMotor` field out of range | the pointer names it; see Tunables |
| L1791 | no usable collider (missing, not kinematic, sensor, 2D, other shape) or a `CharacterMotor` beside it | a 3D kinematic collider, one motor |
| L1792 | no `physics:` block | add a `physics:` block with `space: free` |
| L1793 | the motor entity has a `Parent` | make it a root |
| L1794 | a `MotorLean` field out of range | the pointer names it |
| L1795 | a `MotorLean` that nothing leans | put it on a direct child of the motor, with a `Transform` |
| L1796 | warning: a `MotorLean` pivot authored with a rotation | rotate a child of the pivot |

`move_thrust` returns a `ThrustError` and writes nothing on a motor fault (L1790–L1793), on NaN input and on a second call in a tick (`AlreadyMoved`).

## Gotchas

- A plane body that overlaps the floor reads `stuck` but still drives.
- One `move_thrust` call per body per tick runs on one thread; results are equal at 1, 2 and 8 threads.
- Cost on an unpinned Mac: about 0.5 µs per free body, 4.5 to 5 µs sliding on a floor and a wall.

## Next

- `ludion docs thrust-motor-pivot` — the sprung plane and `MotorLean`.
- `ludion docs thrust-motor-recipes` — level flight, moving surfaces, the side view, contact effects.
- `ludion docs motor` — the walking character; `ludion docs physics` — the bodies and `physics:`.
- `ludion docs nav` — steering velocities; `ludion docs verify-loop` — tracing and testing.
