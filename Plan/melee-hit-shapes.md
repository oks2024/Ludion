# Plan: Melee hit shapes

> **Not started.** Driven by an external game's request 0003: a hero with fast combos and crowd
> sweeps, and soldiers in close individual combat, need weapon shapes that hit what they pass through
> between two ticks, once per swing, in a stable order.

## Problem

`PhysicsWorld::overlap` tests one pose, so a fast swing skips the space between ticks.
`PhysicsWorld::shape_cast` sweeps along a straight line with a fixed orientation, so a blade turning
about a shoulder misses or over-hits. Clip events say when a swing starts and ends, not where the
blade is, and sim reads see the rest pose, not the drawn one.

## Design decisions

1. **An authored component plus an engine-written state component.** `MeleeSwing` (on the attacker)
   is what the game writes; `MeleeSwingState` is what the engine writes. Both are registered
   components, so they are hashed, snapshotted, remapped on restore and reachable over the wire with
   the existing component commands — no new protocol command (Pillar 2 parity by construction).
   Mirrors `CharacterMotor`/`CharacterMotorState`.
2. **A game-scheduled system, `melee_step`.** The game places it after the system that starts swings
   and before the one that reads hits, as it does `play_patterns`/`advance_volleys`. Target colliders
   are read as of the last completed physics step, like every query and the projectile pool.
3. **Lifecycle belongs to the game.** Inserting a fresh `MeleeSwing` starts a swing, changing its
   `swing` id restarts it, removing it stops it (the engine drops the state). A swing finishes by
   itself after its pose source's duration. Start and stop may come from clip events; the engine does
   not wire them. The ECS has no hashed or snapshotted added/removed signal, so a game that removes
   a swing after `melee_step` and inserts a new one before the next would otherwise continue the old
   state: `MeleeSwing.started` is an engine-written flag (serialized only when true) that
   `melee_step` sets on first sight. A fresh component (`started: false`) always restarts, even
   under the same id; a clone of the running one continues.
4. **The sweep follows the rotation by bounded sub-stepping.** Each tick sweeps the pose from its
   value last tick to this tick: the attacker frame is interpolated (translation lerp, rotation
   slerp at a constant angular rate, written component-wise over `ludion_core::math`; nlerp's rate
   peaks mid-interval and would break the bound below under large turns) and composed with the pose source at the interpolated swing time. The tick is split into
   `N` sub-steps; each casts the shape along the straight chord between consecutive sub-poses at the
   first sub-pose's orientation.
5. **The step rule.** `B = reach · (|Δangle| + φ)`, with `reach` the pivot distance plus the offset
   plus the shape's bounding radius and `φ` the attacker's own turn angle over the tick;
   `N = clamp(ceil(B / (0.5 · thickness)), 1, 64)`. No point of the shape strays more than `B / N`
   from the true rotating sweep — half the shape's thickness unless the cap binds, which warns once
   per swing with the achieved deviation. A sub-step with no
   translation (a pure spin about the shape's centre) is an overlap test.
6. **Once per swing, stable order.** Each target is reported at most once per swing id. A tick's new
   hits are sorted by sweep fraction, then entity id, and appended to the swing's struck list; the
   last `new_hits` entries are this tick's.
7. **Target filtering reuses physics layers.** `include`/`ignore` are `LayerSet`s fed to the existing
   `QueryFilter`; the attacker and its whole `Parent` subtree (weapon and limb colliders) are always
   excluded. Sensors are skipped unless the swing opts in with `sensors: true` (a sensor hurtbox),
   matching the query default. No second filter vocabulary.
8. **Shapes:** sphere, box, capsule, cylinder — each has a thickness the step rule can use. Compound,
   convex, mesh and in-plane shapes are refused at document time.
9. **Pose source: hand-authored arcs, plus an opt-in socket that follows a clip joint — provisional,
   owner to confirm.** The first source is `MeleePose::Arc`: from/to angle, duration in ticks, an
   attacker-local axis and pivot, the shape's offset and rotation at angle zero. A socket source
   sampled sim-side from a clip would make clip retiming a replay-moving change and needs an
   exception to the rest-pose rule for sim reads; it joins as a second `MeleePose` variant feeding the
   same sweep.
10. **Gameplay time.** Swing time advances by `game_dt / dt` ticks: a held game clock freezes swings,
    a time scale slows them.
11. **Sequential first.** Attackers sweep in ascending entity order on one thread; a fan-out over
    `ludion_core::par` waits for the many-fighter bench. Results are thread-count invariant either way.
12. **Diagnostics.** An invalid `MeleeSwing` is a document-time error with a JSON Pointer path; a sweep
    that cannot run (an unknown layer, an unbuildable shape) warns once per swing and skips that
    attacker. A world with no physics yet (tick 0, before the first physics step) is an empty world,
    as for projectiles: the swing advances and strikes nothing, with no warning. A `MeleeSwing` in a
    schedule that never ran `melee_step` warns once; a sweep held to the sub-step cap warns once per
    swing. "Once per swing" means once per start: the warning keys carry the frame the swing started
    on, so a fresh swing re-inserted under the same id warns again.

## Phasing

- **01 — Core:** the components, the arc pose source, `melee_step`, codes, schema re-pin; tests for
  tunnelling, once per swing, order, filtering, thread invariance, snapshot/restore and lifecycle.
- **02 — Docs and example:** a `ludion docs` topic, a runnable example, the prelude export.
- **03 — Scale:** a bench of many fighters swinging at once; the external game's scenario test.
- **Later, on the owner's word:** the socket pose source (decision 9).

## Status

- **01 core** — MeleeSwing/MeleeSwingState, the arc pose, melee_step's sub-stepped sweep, L1762/L4394; tests for tunnelling, once per swing, order, layers, 1/2/8 threads, restore, held clock.
- **02 docs and example** — `ludion docs melee-hit-shapes`, `examples/melee_arc.rs`, the facade smoke test, the prelude export, `L1763` for a `MeleeSwing` with no `melee_step`; a world with no physics yet sweeps empty instead of reporting `L4394`.
