---
description: The 3D character motor — CharacterMotor capsule, move_character, MoveReport, platform carry, resize
---

# Character motor

**Scope:** a walking, jumping or crouching 3D character against a physics world: the `CharacterMotor` capsule, `move_character`, the `MoveReport` it returns, platform carry and conveyors, resize and teleport, the `motor` debug draw. Holding a motor to a path corridor is `ludion docs lane`. The 2D tier's `move_and_slide` is `ludion docs collision`; the bodies the motor walks on and pushes are `ludion docs physics`; trigger volumes are `ludion docs physics-sensors`; paths a platform follows are `ludion docs path`. A body that flies, hovers or drifts with inertia is `ludion docs thrust-motor`.

The motor moves the character; the **moveset owns gravity, its own velocity and jump; an external push is the motor's** (`ludion docs motor-push`) — pass `move_character` the displacement you want this tick and read the report.

## The loop

1. Author the capsule in the scene (`CharacterMotor` on a root entity, a `physics:` block in the scene) and `ludion check-scene <scene>` — L1294–L1299 below.
2. Call `move_character::<Transform, TransformHierarchy>(world, hero, displacement)` (`ludion_engine::move_character` is the same call plus the `motor` draw) from a game system registered **before** the engine's physics systems; the report is stamped with the frame the physics write pass runs in next. The physics world does not exist until that pass runs, so a world's first tick returns `MotorError::NoPhysicsWorld`.
3. Assert in a game test on a `MoveReport` sequence (`grounded`, `landed`, `stepped`, `platform`), or print the numbers: `ludion docs verify-loop --section "Numeric trace"` (`<game> --trace`, `trace_with` in `cargo test`; run twice and diff).
4. Look: the game binary with `--debug-draw motor` (`ludion docs debug-draw`).

The worked example is `games/character-course`: its `src/lib.rs` controller is the pattern to copy.

## Format

`CharacterMotor`, all lengths in metres. The origin is the **feet**: the capsule body's centre sits `height / 2` above the entity's translation, and an upright capsule never tilts or yaws with the model (only a `lying` posture yaws, see §Postures). The motor owns its kinematic capsule body; a `Collider` on the same entity is refused (L1295).

| field | default | 1 m preset | valid |
| --- | --- | --- | --- |
| `radius` | 0.35 | 0.28 | finite, > 0 |
| `height` (feet to crown) | 1.6 | 0.9 | ≥ `2 * radius` + 0.001 |
| `slope_limit_deg` | 50 | 45 | in (0, 90) |
| `step_height` | 0.3 | 0.25 | > 0 and < `height` |
| `snap_distance` (ground snap below the feet) | 0.25 | 0.2 | ≥ 0 |
| `skin_width` (gap kept to what it touches) | 0.01 | 0.01 | > 0 |
| `layer` (from `physics.layers`; omitted = `default`) | none | none | a declared name (L1186) |
| `max_slides` | 4 | 4 | 1..=16 |

The defaults are human scale; a 1 m platformer character overrides the first five as in the preset column. An out-of-range field is L1294 at its JSON Pointer (`/step_height`); the cross-field rules (`step_height < height`, `height ≥ 2 * radius`) are not reachable by the JSON Schema.

`CharacterMotorState` is engine-written (grounded, ground entity, the ground's last pose, a height override, the posture in force, the push left, the move still owed to the feet). It rides the world hash and the snapshot; a game never edits it except through the motor functions.

`SurfaceVelocity { velocity: [x, y, z] }` — a conveyor's velocity in m/s in the **collider's local frame** (it turns with the entity). It acts only on a `static` or `kinematic` collider (L1299 otherwise).

## Behaviour

`move_character` runs these in order, then writes the feet (and the rider's yaw) to the pose and the state:

1. **Depenetration** pushes the capsule out of overlap, moving the feet at most `radius` per call. When no clear pose is within that, or four passes do not clear it, the feet stay put and the report has `stuck: true` (crushed; a press never pops the rider through, the game decides): the slide and the platform carry are skipped, `platform` is the default, the grounded/ground/platform record is kept so the next tick carries from where it left off, and the ground probe still runs and can snap the feet. A sink that puts the capsule's core segment (the line between its cap centres) under a surface is never recovered — pushing it out takes more than `radius` — so every such move is `stuck` and the feet stay; on a box floor and on terrain alike.
2. **Collide-and-slide** up to `max_slides` iterations: surfaces within `slope_limit_deg` are walkable; steeper ones are walls for horizontal motion, and creases are handled by sliding along both. Upward motion into a ceiling is removed and reported in `ceiling`.
3. **Step-up**, only when grounded before the call: a wall-class face is climbed (up `step_height`, forward, down) if it lands on walkable ground within `step_height` with headroom for the capsule. An airborne capsule never steps.
4. **Ground probe and snap**: the probe looks `snap_distance + skin_width` below the feet when the motor was grounded before and `displacement.y <= 0`, else `2 * skin_width`. A capsule resting on a ledge rim is grounded by the walkable face under its feet, not the edge's interpolated normal, so rested poses stay bit-stable.
5. **Platform carry**, below.

**`stepped` is the per-tick climb.** A slow walk spreads one step over two or three ticks, each reporting its share; a moveset summing climbs must sum across ticks. It is `Some` only when the feet actually rose that tick.

**Far from the origin.** Beyond 512 m on an axis, where `f32` feet are too coarse to hold a small step, the motor carries the part a move lost into the next (`CharacterMotorState.remainder`), so slow walks keep their speed at 50 km. Within 512 m nothing is carried; a teleport and a suspend drop it. Move a far character with `teleport_character`, not a `Transform` write, or it keeps one stale remainder of up to 6 mm.

**Props.** A free (dynamic) prop is pushed by the capsule; a pinned prop blocks like a wall; a rigid body never pushes the character; a game pushes it with `push_character` (`ludion docs motor-push`). `move_character_with(…, Some(&mut constraint))` takes a `MoveConstraint` whose `project(feet, step)` reshapes every applied horizontal displacement, the platform carry included (a lane, a rail, a plane lock); it may also return a capped `correction`, swept along its own axis and reported through `corrected`. Vertical motion and depenetration are never shaped.

### Platform carry

A motor that ended its last call grounded on a `static` or `kinematic` support (or another motor) is carried **once per tick, on its first call**: the support's translation and its yaw about its own pivot since the stored pose (read through the derived world pose, so parented platforms work), plus its `SurfaceVelocity` times the gameplay `dt` (zero while a clock hold freezes it). A support that has been put below the motor since then (`Parent`) no longer carries it. The yaw also turns the rider. The carry is swept like a move: it stops at walls and ceilings and never steps. The surface displacement is swept first against everything, the support's own collider included (a belt's end stop holds the rider); the rigid part follows with the support excluded.

**Why after the slide.** Casts see colliders as of the last step, so the support sits at its previous pose. Sliding and probing in that frame keeps the rider's relation to its support exact; carrying first would put a rider on a descending platform inside the stale collider and depenetration would push it up every tick.

**No carry from `rigid` supports** — their collider is already at this tick's pose, so carrying would double-count; `ground.entity` still names them. Dynamic bodies get no surface velocity. Move the platform **before** the motor's call; a platform moved after it is carried next tick.

## The report

| `MoveReport` field | a moveset reads it for |
| --- | --- |
| `grounded`, `landed` | walk or fall; `landed` = began airborne, ended grounded (the thud, the double-jump reset) |
| `ground` (entity, point, normal, `walkable`, `distance`, `surface`) | what it stands on; a steep floor is reported with `walkable: false`; `surface` is the collider's `SurfaceTag` or the scene default (`ludion docs collision`) |
| `ceiling`, `walls` | head bump (zero vertical speed); one wall per entity and plane, sorted by travel distance then entity; each `SurfaceHit` carries `surface` too; the `motor` trace's `ground`, `ceiling` and `walls` carry the surface `name`, omitted when none |
| `stepped` | the climb of this tick (above) |
| `platform` (entity, translation, yaw, surface) | what carried it; default (no entity) when no carry ran or the move was stuck |
| `moved`, `height`, `posture` | the feet's total movement incl. depenetration and carry; the capsule height used; the posture in force (`None` = the motor's own shape) |
| `stuck` | crushed: no clear pose |

`platform` holds the *intended* carry even when a wall blocked it. Takeoff momentum is `(platform.translation + platform.surface) / dt`; the motor never adds momentum itself. Static floors report their entity with zeros. Two calls in one tick carry only on the first; with several motors, **call order is game order**.

## Resize, fits, teleport

- `resize_character(world, hero, height)` → `ResizeReport { height, blocked_by }`. Shrinking always succeeds with the feet planted. Growing is tested first against a skin-lifted capsule at the feet: when something is inside it the height stays and `blocked_by` names the lowest-id blocker. A height the motor would reject (below `2 * radius + 0.001`, non-finite, not above `step_height`) is `MotorError::InvalidHeight`; growing past the authored `height` is allowed.
- `fits_character(world, hero, height)` → `Result<bool, MotorError>` is that test without changing anything. A non-finite overlap query counts as "fits".
- The test reads the last completed step: a ceiling despawned in tick N still blocks in N and is gone in N + 1.
- `probe_character_ground(world, hero, feet)` → `Result<Option<GroundProbe>, MotorError>` runs the motor's own ground probe, cast from `step_height` above `feet` over `step_height + snap_distance + skin_width`. The result is `ground` plus `rest_y` (the feet height the motor would settle at); `None` means no ground a walk could reach, including an obstacle above the step. It uses the crouched height and the motor's layer filter, does no headroom test, and moves nothing. It draws `MOTOR_PROBE`.
- `teleport_character(world, hero, feet, yaw)` places the feet and yaw **without driving the capsule**: no prop on the way is pushed, and none near the old or new spot is launched. It clears grounded, ground, platform and the carry tick (no carry next tick) and restores the authored shape (no posture, the authored height) when a posture or crouch was in force and the authored shape fits at the new spot, and nulls a `LaneConstraint`'s `s` so the lane re-acquires globally (`blend` kept). A sleeping prop beside either spot is woken and shows one gravity step of speed before it settles — a wake, not a launch. A plain `Transform` write is a **move**: it drives the capsule and pushes props, and keeps the grounded record: when the old support moved or turned that tick, the next call carries the new feet with it, about the old support's pivot, once. Reposition a rider with `teleport_character` (`ludion docs physics` §Teleports for rigid bodies).

## Postures

```yaml
CharacterMotor:
  radius: 0.3
  height: 1.75
  postures:                       # optional; empty is omitted from saved text
    crouch:
      shape: { upright: { height: 1.1 } }   # radius optional, defaults to the motor's
      step_height: 0.2                      # optional overrides: step_height, slope_limit_deg, snap_distance
```

- A posture is a named upright capsule plus optional tunable overrides. `CharacterMotorState.posture` names the one in force; `None` is the motor's own shape. `motor_in_force(motor, state)` returns the motor the solver, the write pass and the fit tests all use: the posture applied, then the `resize_character` height override on top.
- **`lying`** is a horizontal capsule along the facing (local −Z) for prone and crawl: `shape: { lying: { length: 1.7, radius: 0.17, offset: 0.35 } }`. It yaws with the entity's `Transform` (the twist about +Y; never pitch or roll), its centre is `offset` ahead of the feet and a radius above them, and `offset` (default 0) must satisfy `|offset| <= length/2 - radius` so the feet stay under the axis. In `motor_in_force` its `radius` is the lying radius and `height` is `2 * radius`. Every query (moves, batches, ground probe, fits, the physics body) uses it; `step_height` must stay below `2 * radius`. Bad fields are L1294 at `/postures/<n>/shape/lying/{length,radius,offset}`.
- Names are non-empty with no `/` or `~`. A bad posture is L1294 at its own pointer (`/postures/crouch/shape/upright/height`, `/postures/crouch/step_height`); a field it inherits from the motor is reported at `/postures/crouch` and says so.
- `set_character_posture(world, hero, Some("crouch"))` → `PostureReport { posture, blocked_by }`. Checks in order: `NoMotor`, `NoPose`, `Suspended` (resume takes a posture), `UnknownPosture`, `InvalidMotor`. A posture taller or wider than the shape in force, and any switch to, from or between `lying` postures (tested at the pose's yaw), is fit-tested at the feet first: a blocker leaves everything unchanged and `blocked_by` names the lowest-id collider (last completed step, as for resize). Otherwise the posture is set and any height override cleared. `None` stands back up. Same posture again is a success.
- `resize_character` works on top of a posture; the next posture change clears its override. On a lying posture it is `InvalidHeight` (change posture instead); `fits_character` while lying asks whether an upright capsule of that height and the motor's radius fits (the stand-up test).
- `turn_character(world, hero, yaw)` → `TurnReport { yaw, blocked_by }`. An upright motor turns at once. A lying one turns in steps of at most 15°, each destination fit-tested; the first blocked step stops it, `yaw` is what was written and `blocked_by` names the blocker (rigid props block too). `NoMotor`, `NoPose`, `Suspended`, non-finite yaw, then `NoPhysicsWorld` when a test is needed.
- `MoveReport.posture` says which posture the move used. A `CharacterMotorState.posture` naming an undeclared posture is L1540 in check-scene and L4170 at runtime (once per entity); the motor runs its base shape.

```rust
// stand/crouch from input; a refused stand keeps the crouch
let want = if crouch_held { Some("crouch") } else { None };
if let Ok(report) = set_character_posture(world, hero, want) {
    if report.blocked_by.is_some() { /* still crouched under the ceiling */ }
}
```

Prone and crawl recipe: while the key is held, `set_character_posture(world, hero, Some("prone"))`, a `blocked_by` goes in the prompt; `move_character` along the facing crawls (the lying body's tip never overlaps a wall: it slides like the upright one); turn with `turn_character`, never a raw `Transform` yaw write; on release `set_character_posture(world, hero, None)` and retry each tick while `blocked_by` is `Some`.

## Suspend and resume

- `suspend_character(world, hero)` parks the motor: `CharacterMotorState.suspended` becomes `true`, the grounded record, ground, platform and carry tick clear, the height in force stays, and the capsule **body is gone at the next physics write**. Every move (`move_character`, `move_character_with`, `move_characters`) and `teleport_character` is `MotorError::Suspended`. It is idempotent. `resize_character`, `fits_character` and `probe_character_ground` still work on a parked motor. `suspended` is omitted from the state while `false`.
- `character_fit(world, hero, None, feet, yaw)` → `Result<Option<EntityId>, MotorError>` is the resume test without changing anything: the lowest-id collider inside the upright capsule at the height in force, `None` when it fits. `yaw` does not change the fit of an upright capsule. `Some(posture)` tests that declared posture's capsule instead (no height override); an undeclared name is `MotorError::UnknownPosture`. `None` is the motor's own shape, wearing the height override only while no posture is in force.
- `resume_character(world, hero, feet, yaw, None)` → `ResumeReport { resumed, blocked_by }`. A blocker gives `resumed: false` with the motor still parked and the pose unchanged; `posture` `Some(name)` tests that posture and sets it (the height override is cleared); `None` tests the motor's own shape and clears any posture. A fit writes the pose, clears the state like a teleport (no props pushed, a `LaneConstraint`'s `s` nulled) and the capsule is rebuilt by the next write. A motor under a `Parent` is `MotorError::Parented` (reparent it to the root first); one not parked is `MotorError::NotSuspended`.
- `switch_to_ragdoll` and `switch_skin_to_ragdoll` suspend the motor on the switched entity or its nearest ancestor with one.
- **A carried or ragdolled guard:** suspend it when something else takes the entity (a ragdoll switch does so itself; a carry, a `Parent`). To revive, put the entity back at the root, walk a candidate list and take the first that fits:

```rust
let spot = candidates.iter().copied()
    .find(|s| matches!(character_fit(world, guard, None, *s, 0.0), Ok(None)));
if let Some(feet) = spot { let _ = resume_character(world, guard, feet, yaw, None); }
```

Call these from a system registered before the physics systems.

- **`IgnoreCollisions { with }`** (a component on the motor) makes the motor's own queries look through one entity's collider: its sweeps, ground probes, posture and resize tests, `character_fit` and `resume_character`. Two capsules at a 0.5 m choke overlap, so a paired action ignores its partner. It changes only what the motor sees: the solver's contacts with a dynamic body that `with` names still push it. It holds a list of at most four entities (`L1759`; past four the first four count); without the component every result is unchanged. `character_fit_ignoring(world, hero, None, feet, yaw, Some(&[partner]))` is `character_fit` looking through that list for that one test, in place of the component's.

## Carrying

**Drag carry** (a guard hauled by the collar): the body hangs from a **kinematic anchor** that is a plain `Parent` child of the walking motor, and the carrier's own capsule must not fight the body. No new component: a `Joint` end may be `kinematic` (posed from its world pose; its pose write is a velocity, so the joint drags the body smoothly and wakes a sleeping part).

```yaml
physics:
  layers:
    - name: body        # every ragdoll part, authored, never edited
    - name: carrying    # the carrier's layer while it carries
      ignores:
        - body
    - name: anchor      # sits inside the capsule: meets nothing
      ignores:
        - default
        - body
        - carrying
        - anchor
```

- **Pick-up order:** switch the guard to ragdoll (suspends its motor); spawn the `anchor` under the carrier (`Parent`, local translation at the shoulder, `body: kinematic`, `layer: anchor`); set the **carrier's** `CharacterMotor.layer` to `carrying`; add the torso `Joint` to the anchor (`a: anchor`, `anchor` is in the anchor's frame; the zero is captured at formation). **Drop:** remove that `Joint`, restore the carrier's layer, despawn the anchor.
- **Why the carrier's layer:** the parts stay on `body` for their whole life, so no jointed body rebuilds and no joint zero is re-captured; the edit rebuilds only the carrier's capsule, which carries no joint. The motor's casts skip the layers its own layer ignores and the solver's groups filter the pair, so a carrying motor passes through every `body` part while the parts still meet the world. Not `IgnoreCollisions`: it is motor-query-only, capped at four entities, and the solver still pushes parts against the capsule.
- **Shoulder carry:** `switch_ragdoll_to_assembly` the guard, then `reparent` it under the carrier (the motor is suspended, so no `L1297`). Drop with `switch_to_ragdoll_with`; revive with `resume_character`.
- **Gotchas:** a carrying motor passes through every `body`-layer part, including other bodies; snapping the anchor with `teleport_kinematic` jerks the body (a velocity-free snap, the joint then yanks).
- Proof: `crates/ludion-physics/tests/carry_anchor.rs`, `crates/ludion-engine/tests/body_carry.rs`.

## Pushes

Knockback is `push_character`, a decaying push velocity the motor plays out on its first move call of a tick: `ludion docs motor-push`.

## Freshness

Casts and overlaps see the last completed physics step. A press or wall coming at the character is seen one tick late: one tick of overlap, then depenetration, and `stuck` up to a tick late; the platform carry is the explicit exception. Queries skip sensors by default, so the motor never stands on, or reports, a trigger volume (`ludion docs physics-sensors`). The motor's own capsule and the layers its `layer` ignores (`ludion docs collision-layers`) are excluded from its casts.

No query of the motor sees a collider below it in the `Parent` hierarchy, at any depth: a hurtbox, a shield or a picked-up prop never obstructs its own character.
A prop held by a `Joint` is not below it: at the feet the character rides it, unless named in `IgnoreCollisions`.

## Debug draw

Category `motor` (`DebugCategories::parse("motor")`), drawn only by `ludion_engine::move_character` and `probe_character_ground`, hash-neutral. Colours are consts in the prelude so a game can match them:

| const | draws |
| --- | --- |
| `MOTOR_GROUNDED` / `MOTOR_AIRBORNE` / `MOTOR_STUCK` | the capsule: green, orange, red |
| `MOTOR_GROUND_NORMAL` | the ground normal at the contact |
| `MOTOR_WALL` / `MOTOR_CEILING` | each wall normal / a cross and ray at the ceiling |
| `MOTOR_CARRY` | the carry vector |
| `MOTOR_PROBE` | the ground probe, `ground_probe_reach` long; from `probe_character_ground`, from `step_height` above the probed feet down over snap + skin |

## Batch moves

`ludion_engine::move_characters(world, &moves, &mut out)` moves a slice of `(EntityId, displacement)` in one call; `out[i]` answers `moves[i]` (the slices must match in length). Each mover is validated in slice order, the collision solves run in parallel over fixed chunks of 16, then the results apply in slice order, so the outcome never depends on the thread count.

- **Carry:** every support pose is read at the tick-start pose, so a motor riding another motor lags its carrier by one tick, whatever the slice order.
- **Serial equivalence:** with no rider, the batch equals serial `move_character` calls tick for tick.
- **Refusals:** a duplicate entity is `MotorError::DuplicateInBatch` (the first entry moves); a motor with an active lane (a path and a non-zero `blend` or `engaged`) is `MotorError::LaneInBatch` — the batch applies no lane constraints, so call `move_character` for it. Any entity whose `LaneConstraint` is gated active is refused, one whose path fails to load included.
- **When:** many motors per tick (figures: `ludion docs physics-scale`). A few motors, or any lane motor, use `move_character`.

## Diagnostics

| code | raised when |
| --- | --- |
| L1294 | a `CharacterMotor` field is out of range (the push tunables too; check-scene, and at runtime for a motor built in Rust) |
| L1295 | a `CharacterMotor` and a `Collider` share an entity (check-scene, runtime) |
| L1296 | a `CharacterMotor` in a scene with no `physics:` block — its capsule is never built (check-scene, once at runtime) |
| L1297 | a `CharacterMotor` entity has a `Parent`; it writes world-space feet (check-scene, once at runtime); a suspended motor is exempt |
| L1298 | a `SurfaceVelocity` component is non-finite (the component validator) |
| L1299 | a `SurfaceVelocity` entity has no `Collider`, or a rigid one (check-scene) |
| L1540 | a `CharacterMotorState.posture` names a posture the `CharacterMotor` does not declare (check-scene) |
| L4170 | the same at run time (once per entity); the motor runs its base shape |
| L1186 | the motor's `layer` is not declared in `physics.layers` |

`MotorError` (`NoMotor`, `NoPose`, `NoPhysicsWorld`, `NonFiniteDisplacement`, `InvalidMotor`, `InvalidHeight`, `NonFiniteTeleport`, `NonFiniteFeet`, `Suspended`, `NotSuspended`, `Parented`, `UnknownPosture`, `NonFinitePush`, `PushTooFast`) are `Err` returns with a message, not codes. `ludion explain L1294` prints the fix.

## Gotchas

- **A raw `Transform` yaw write while lying is a move**, untested: depenetration resolves the overlap next tick. Use `turn_character`; props block a lying turn, and a thin collider can slip between two 15° steps.
- **Registered after physics:** a motor system registered after the engine's physics systems stamps reports with the wrong frame; register it before.
- **A moveset that sums `stepped` per call** under-counts a slow climb; sum across ticks.
- **Not modelled:** carry from `rigid` supports, surface velocity on dynamic bodies, curved belts (straight segments only), airborne step-up, platform pitch and roll (only yaw carries).
- **Removing `CharacterMotor` is not a suspend:** the settings and state are lost; use `suspend_character`.
- **Capsule against box and heightfield is exact:** the motor's own casts, contacts and prop-push casts answer a capsule or ball against a box collider in closed form, exact on any box size, and against a heightfield's (terrain's) triangles the same way, a cast sweeping over 256 cells going through parry unless it starts touching, which is a hit at distance 0; a capsule whose core is under a triangle's face is pushed out along its upward normal, never through. A box or convex prop's push cast against a box over 16 m half-extent is still clipped to the query's bounds plus 1 m, because parry loses precision on large boxes; a deep overlap whose answer lands on a clip face falls back to the whole box. Every other shape pair, the public `shape_cast` and every other public query, round cuboids, compound colliders and meshes go through parry unclipped.
- **Reports are unhashed**: `PhysicsWorld::last_move_report` keeps each motor's last one for tools and the trace; the pose and `CharacterMotorState` are the hashed result.

## Next

- `ludion docs physics` — the bodies the motor pushes; `ludion docs physics-sensors` — triggers
- `ludion docs motor-push` — knockback; `ludion docs lane` — a path corridor for the motor; `ludion docs collision` — the 2D `move_and_slide`; `ludion docs path` — moving platforms
- `ludion docs debug-draw`, `ludion docs verify-loop` — seeing and tracing a move
- `ludion docs nav` — walkability grid, shared flow fields and `NavAgent` steering (feeds the motor).
