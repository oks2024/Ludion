# Thrust motor — inertial free-moving bodies

## Status

**Mechanized; owner look and pinned-machine runs owed.** An external game asked for a generic motor for bodies that fly, hover or drift. Built:

- **The motor** (Lore 2718): `ThrustMotor`, `move_thrust`, `ThrustIntent`, `ThrustReport`, contacts, codes L1790–L1793.
- **Plane spring and lean** (Lore 2723): `ThrustPlane.spring`, `MotorLean`, the `thrust` debug-draw category and trace channel, codes L1794–L1796.
- **Seams** (Lore 2727): flat-sided bodies no longer catch between abutting boxes, cylinders and convex shapes.
- **Example and record**: `cargo run -p ludion-testkit --example thrust_motor` (the scene stays in `examples/gallery/staged/` until a pinned machine blesses it), the driven tests, a thread-count test, towed-load tests, an ignored cost bench, `ludion docs thrust-motor`, `thrust-motor-pivot` and `thrust-motor-recipes`.
- **Flying agents on it**: a flying `NavAgent` on the motor steers in its plane and is fed by `ThrustLinear::Velocity`; `ludion docs nav-flyers`, example `nav_flyers`.

## Decisions

- **Named `ThrustMotor`.** "Flight" excludes boats and hover craft; "vehicle" is reserved by `Plan/physics.md` for the wheeled rigid body.
- **Kinematic, shaped by the entity's own collider.** The collider the game sees is the one that moves; the motor owns no body.
- **Intent is body-axis thrust or a world velocity; turn is rates or a facing.** `NavSteering.velocity` fits as is, and one integrator gives both the same limits.
- **`drag` and `grip` are separate.** Coasting loss and sideways decay are different feels; `grip` 0 drifts. Lateral and vertical thrust default to 0. No boost flag: tunables are live, and lowering `max_speed` bleeds speed off.
- **Velocity and spin live in `Velocity`**, already hashed and snapshotted, so a game launches by writing it.
- **One speed rule at contacts:** never faster than the largest of the incoming speed, `max_speed` and an inbound obstacle's surface speed. A launch pad writes `Velocity`.
- **Its own velocity-driven contact loop**, not the character's floor-based solver.
- **A kinematic obstacle moves the body; another thrust motor or a `CharacterMotor` stops it and never shoves it** (a walker must not push a large body). Closing bodies share the gap, so the result does not depend on call order.
- **The time of the last pose change belongs to the physics world.** A per-motor value goes stale when a game stops driving a body. It rides the physics blob as an optional tail with no version bump, once: an older build refuses it and never misreads it.
- **Far from the origin the rounding remainder is carried** in hashed `ThrustMotorState`.
- **Lean is sim state on a child pivot.** Sockets and child colliders read stored transforms, so a presentation-only lean would disagree with the picture. The collider stays level.
- **The plane spring is damped against the world**, so a moving `at` is trailed; its limit is a wall at rest, met by position in the sweep.
- **Seams use the obstacle's own face planes**, read at the cast's start pose, with no step-height constant. A hit on a many-part collider is never dropped: a cast returns one hit per collider, so dropping one can hide a real one.
- **Test with seeded random poses, moving obstacles, far origins, skipped calls and scaled time.** Hand-picked angles and small seed counts hid contact and seam bugs.

## Cut

A batch move call, rider carry, buoyancy, terrain following and steering.

## What would reopen it

- **Triangle seams.** Terrain, heightfields and meshes can catch a flat-sided body; spheres and capsules are nearly clean (`ludion docs thrust-motor`). Reopen when a game needs a flat-sided body on rough ground.
- **A batch call**, when the per-body cost shows up in a profile.
- **Rider carry**, when a game needs a body or character to stand on a moving thrust body.
