---
description: Knockback for motor characters — push_character, push_drag/push_friction, decay, wall clipping
---

# Motor pushes

**Scope:** an external impulse on a `CharacterMotor` (a hit, a blast, a shove): `push_character`, its two tunables, how the push decays and where it stops. The motor itself, `move_character` and `MotorError` are `ludion docs motor`.

## Push a character

`push_character(world, hero, [vx, vy, vz])` → `Result<(), MotorError>` adds a world-space velocity in m/s to `CharacterMotorState.push`; two pushes before the next move sum. It refuses, in this order: `NoMotor`, `Suspended`, `NonFinitePush` (the velocity you passed is NaN or infinite), `PushTooFast` (the sum would exceed `MAX_PUSH_SPEED`, 1000 m/s). The cap is an error, not a clamp: a silent clamp would hide a units slip such as km/h passed as m/s. Call it from a game system registered **before** the engine's physics systems, as for `move_character`.

## Tunables

On `CharacterMotor`; both are omitted from saved text at the default, and a bad value is L1294 at `/push_drag` or `/push_friction`.

| field | unit | default | valid |
| --- | --- | --- | --- |
| `push_drag` | 1/s | 3 | finite, ≥ 0 |
| `push_friction` | m/s² | 8 | finite, ≥ 0 |

Drag acts on every axis. Friction acts only while grounded and only on the horizontal part; it stops a push in finite time, where drag alone only thins it.

## Behaviour

- **First move call of a tick.** The push plays out on the motor's first `move_character`, `move_character_with` or `move_characters` entry of the tick, and its displacement adds to the walk displacement before collide-and-slide. A motor the game does not move holds its push.
- **Closed-form decay.** The push is integrated over the gameplay `dt` in closed form, so the distance does not depend on the tick length: slow motion plays the same knockback over more ticks (gap between scale 1 and 0.25 measured 6.3e-6; the test allows 1%). A held frame (`ludion docs game-clock`) neither moves nor decays it.
- **Clipping after the solve.** Each wall removes the push's inward horizontal part; a ceiling stops upward speed; ending the move grounded stops downward speed. Below 1e-3 m/s the push is exactly zero, so a push never creeps.
- **Upward pushes.** Snap-down is allowed only for a non-rising displacement, so an upward push lifts the motor off the ground for as long as it rises.
- **Batch equals single.** `move_characters` applies the same push as serial `move_character` calls.
- **Teleport clears it.** `teleport_character` (and `resume_character`) zeroes the push: knockback aimed at the old spot means nothing at the new one. A push added after the teleport plays once on the next move call. `resize_character` and `set_character_posture` keep it.
- **Suspend clears it.** `suspend_character` zeroes the push; `push_character` on a parked motor is `Suspended`.
- **Rigid bodies never push a character.** Only a game-set push moves it.

## Gotchas

- **Only the clipped push is stored.** The walk displacement is never kept, so `CharacterMotorState.push` is the knockback left, not the motor's speed.
- **Move a motor once per tick, before the physics write.** A motor moved both before and after the write in one tick gets its push applied twice: the write starts a new first move call.
- **`pending_push_displacement(world, hero)`** reads, before you move, the displacement the next move call adds for the push (`[0; 3]` when none is due); a game that needs the effective move, or that draws it, adds it to its walk. The `motor` debug draw already does.
- **No verb clears a push.** Suspend and teleport clear it as a side effect; to cancel one, push the negative of `CharacterMotorState.push`.

## Next

- `cargo run -p ludion-engine --example motor_push` — a push into a wall, printing the clipped push
- `ludion docs motor` — the motor, its report and errors
- `ludion docs game-clock` — holds and slow motion
