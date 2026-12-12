---
description: The thrust motor's plane and spring, and MotorLean, the pivot that banks with the body
---

# Thrust motor: plane, spring and lean

**Scope:** holding a `ThrustMotor` body to a plane, letting it ride a spring off that plane, and banking its mesh. The motor itself is `ludion docs thrust-motor`.

## The plane

```yaml
      ThrustMotor:
        plane:
          axes: xz          # or xy
          at: 0.5
          spring:           # omit for a hard lock
            response: 4.0
            max_offset: 1.0
```

`axes: xz` is a ground-like plane held at `y = at`; `xy` is a side view held at `z = at`, where heading 0 points the nose at `+Y`. `at` is live: write it to change altitude. The body turns only about the plane's normal (pitch and roll intents and `Face.up` are ignored), and `drag`, `grip` and `max_speed` act in the plane.

**Hard lock** (no `spring`): the body sits at `at`, `lift_acceleration` does nothing, a written velocity's normal part is dropped, contacts resolve in the plane, and an obstacle above or below does not block.

**Spring** (`response` in 1/s, default 4, > 0; `max_offset` in m, default 1, > 0): the body may leave `at` through `up` thrust, a written `Velocity` or a contact, and returns critically damped, stable at any timestep.

- Contacts resolve in full 3D: a floor blocks and can push the body up.
- Held lift settles `lift_acceleration / response²` off `at`, at most `max_offset`.
- The damping is against the world: an `at` moving at `s` m/s is trailed by about `2 * s / response` m.
- `max_offset` is a wall at rest with no contact reported: outward speed is lost, so a ramp taller than it blocks the body. A body already beyond it is swept back.
- A `Velocity` intent's normal part is ignored.
- With `collision: stop`, a floor the spring presses on holds the body in place. A body blocked on its way to its plane rests a skin short.
- With zero thrust, a soft spring and `bounce`, a body on a floor 50 km out can keep bouncing at about 0.1 m/s.

## MotorLean

`MotorLean` rolls a pivot into turns and pitches it with forward acceleration. Put it on a **direct child** of the motor entity, and the mesh below the pivot: the motor's collider stays level.

```yaml
  - name: body-lean
    components:
      Parent:
        index: 2
        generation: 0
      Transform: {}
      MotorLean:
        turn_deg: 30.0
        strafe_deg: 12.0
        accel_deg: 8.0
```

| field | default | valid | changes |
| --- | --- | --- | --- |
| `turn_deg` | 25 | -90..=90 | roll at full turn rate; negative leans out |
| `strafe_deg` | 0 | -90..=90 | roll into the sideways push; negative leans away |
| `accel_deg` | 5 | -90..=90 | pitch at full forward acceleration, nose up |
| `response` (1/s) | 6 | > 0 | how fast the lean follows |

Each tick the engine writes the pivot's `Transform.rotation` as `[pitch, 0, roll]`, overwriting any edit: put a fixed offset on a child of the pivot. The lean is sim state (it is in `WorldHash`), so a muzzle or seat below the pivot is where it is drawn.

**It follows acceleration on both axes, so it fades at a steady speed.** A held strafe's tilt with `strafe_deg` 20, `strafe_acceleration` 20 and the default `response`: at `grip` 0 it peaks near 16° after 0.5 s, is 13° at 1 s and falls to 0 once the speed cap is reached; at `grip` 4 it peaks about 8° and is under 1° after 1 s. For a held tilt, write the rotation of a pivot of your own, with no `MotorLean`.

- A motor with `strafe_acceleration` 0 gives no strafe roll. A turn can still show in it: up to 0.8°, and 1.6° while tunables change live.
- A contact that changes the speed at once shows as a lean (pitch and strafe), smoothed by `response`.
- **Sockets:** read a socket below the pivot **before** `move_thrust`, in a system registered ahead of the driver. After it, this tick's body meets last tick's lean.
- A tick without `move_thrust` eases pitch to 0 and holds the roll. A teleport keeps the lean.
- The tilt stays after `MotorLean` or the motor is removed. To reset it, zero the pivot's `Transform.rotation` and remove `MotorLeanState`.

## Next

- `ludion docs thrust-motor` — tunables, contacts, diagnostics (L1794–L1796 are the lean's).
- `ludion docs thrust-motor-recipes` — level flight, riding a moving surface, the side view.
- `ludion docs character-sockets` — what reads below a pivot.
