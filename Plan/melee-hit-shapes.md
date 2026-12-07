# Plan: Melee hit shapes

> **Steps 01–02 and 04–07 shipped (06 covers the bench and scenario); bench runs on both pinned machines owed** (see Status). Driven by an external game's request 0003: a hero with fast combos and crowd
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
   under the same id; a clone of the running one continues. Swing time is anchored at the
   insertion tick `N`, for arcs and sockets alike: that tick sweeps no swing time (`s0 = s1 = 0`),
   only an overlap test at pose(0) when the clock advances, which strikes what the shape starts
   inside. A swing therefore covers gameplay instants `[N, N + ticks]`, aligned with a clip started
   on the same tick; an arc's motion runs on ticks `N + 1 … N + ticks`. A fresh swing on a held
   tick does nothing; its first advancing tick sweeps from pose(0).
4. **The sweep follows the rotation by bounded sub-stepping.** Each tick after the insertion tick
   sweeps swing time `s0 → min(s0 + advance, ticks)`, the pose from its value last tick to this
   tick: the attacker frame is interpolated (translation lerp, rotation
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
9. **Pose source: hand-authored arcs, plus an opt-in socket that follows a clip joint — the socket
   has shipped; the owner's confirmation is still owed.** The first source is `MeleePose::Arc`:
   from/to angle, duration in ticks, an attacker-local axis and pivot, the shape's offset and
   rotation at angle zero. The socket, `MeleePose::Socket` (decision 13), samples a clip sim-side:
   clip retiming becomes a replay-moving change, and the socket is the one exception to the
   rest-pose rule for sim reads. It feeds the same sweep.
10. **Gameplay time.** Swing time advances by `game_dt / dt` ticks: a held game clock freezes swings,
    a time scale slows them.
11. **Sequential, then fanned out when the bench asked.** A serial pre-pass advances every
    attacker's state; the sweeps then run in parallel chunks of eight attackers through
    `World::par_join_fold`, each read-only against the world, and a serial write-back applies the
    outcomes, faults and caps in ascending entity order. Results are thread-count invariant.
12. **Diagnostics.** An invalid `MeleeSwing` is a document-time error with a JSON Pointer path; a sweep
    that cannot run (an unknown layer, an unbuildable shape) warns once per swing and skips that
    attacker. A world with no physics yet (tick 0, before the first physics step) is an empty world,
    as for projectiles: the swing advances and strikes nothing, with no warning. A `MeleeSwing` in a
    schedule that never ran `melee_step` warns once; a sweep held to the sub-step cap warns once per
    swing. "Once per swing" means once per start: the warning keys carry the frame the swing started
    on, so a fresh swing re-inserted under the same id warns again.
13. **The socket pose source.** `MeleePose::Socket { skin, joint, ticks }`: `skin` defaults to the
    attacker, `ticks` is the swing's length (the game picks the clip window), and the swing's
    `offset`/`rotation` sit in the joint frame. At swing time `s` the local pose is
    `rel ∘ joint_model(instant(s)) ∘ (offset, rotation)`. `rel` is the skin's world pose in the
    attacker frame at this tick, or the attacker's scale alone when the skin is the attacker. The skin
    is taken as rigid on the attacker within a tick. `joint_model` composes the chain from the root in
    scalar `f64` and narrows once, so it is bit-exact across architectures. Every joint takes the
    channels the render path samples: clip or blend, crossfade, `AnimationLayers`, through one shared
    per-joint sampler. A joint nothing samples takes its rest. `hold` is not applied and `SkinBone`
    followers are ignored, because both are presentation. Each sub-step maps its swing time to the
    exact gameplay instant `game_instant − round((s0 + advance − s) · 65536)` Q16 (`s0` on the
    insertion tick, so `instant(0)` is this tick's). It does not lerp the
    tick-end poses, because a clip can turn about 90° in one tick. The step rule's `B` has no closed form
    here: it is estimated from the world pose at 8 equal steps (`Σ|Δcentre| + bound_r · Σ φ`). A clip
    that curves sharply between probes can therefore exceed the half-thickness bound; the docs'
    Gotchas say so. A dead or untransformed skin, no skinned mesh, a voxel assembly or an unknown joint
    (help: the nearest joint) reuses `L4394`, once per start of a swing. Each arises when the rig
    resolves, before the sweep: once per attacker per tick, one `SkinRests` lock, the joint lookup
    and the root-first chain; every sub-step then samples that rig with no lookup, lock or
    allocation. Document time adds only `ticks: 0` and an empty `joint` to `L1762`. The pose reads
    record `&Animation`, `&AnimationLayers` and `&BlendClock`, which a game declares. A blend's phase
    is read relative to the instant its `BlendClock` stands at, by the signed time from it: extract
    reads after a step, where the clock stands at the floor tick; the sim reads inside the tick,
    where `blend_clocks` has already advanced it to this tick's instant, so a sub-step extrapolates
    backward at the tick's rate. The order is pinned: `blend_clocks` runs **before** `melee_step`.

## Phasing

- **01 — Core:** the components, the arc pose source, `melee_step`, codes, schema re-pin; tests for
  tunnelling, once per swing, order, filtering, thread invariance, snapshot/restore and lifecycle.
- **02 — Docs and example:** a `ludion docs` topic, a runnable example, the prelude export.
- **03 — Scale:** a bench of many fighters swinging at once; the external game's scenario test.
- **04 — Socket pose:** the socket pose source (decisions 9 and 13).

## Status

- **01 core** — MeleeSwing/MeleeSwingState, the arc pose, melee_step's sub-stepped sweep, L1762/L4394; tests for tunnelling, once per swing, order, layers, 1/2/8 threads, restore, held clock.
- **02 docs and example** — `ludion docs melee-hit-shapes`, `examples/melee_arc.rs`, the facade smoke test, the prelude export, `L1763` for a `MeleeSwing` with no `melee_step`; a world with no physics yet sweeps empty instead of reporting `L4394`.
- **04 socket pose** — `MeleePose::Socket`, the sim joint read (`f64` chain, exact instant per sub-step, no `hold`), the 8-probe step estimate, socket misses on `L4394`, `L1762` for `ticks: 0` and an empty joint; render's per-joint sampler factored out and shared; tests for the draw cross-check, tunnelling, 1/2/8 threads, restore, retimed clip, `hold` and a held clock, misses and the drift gate; component schemas re-blessed (protocol hash unchanged). Leftovers: no cheaper distant-crowd animation path (request 0012 parked; every skinned instance is sampled every extract); no document-time check of the socket joint.
- **05 review fixes** — the blend phase reference (`clock_at`, a signed fraction; continuous socket poses across ticks on a blend with an override layer), swing time anchored at the insertion tick for arcs and sockets (decisions 3, 4: an arc's motion now starts and finishes one tick later; the pose(0) overlap strikes what it starts inside), the socket rig resolved once per attacker per tick, the pinned `blend_clocks` → `melee_step` order, docs Gotchas for phantom chords and `asset.reload`; render unchanged. Leftover: `asset.reload` does not invalidate the sim's clip and skin cache (`SkinRests`), so a socket reads the old clip until the world is rebuilt. No lint or warning yet when `melee_step` is scheduled before `blend_clocks`.
- **06 bench and scenario** — `an_arc_sweeps_a_line_of_ten_and_strikes_all_ten` (one arc, ten soldiers on a line, each struck once in sweep order); `tests/melee_bench.rs`, ignored: 500 fighters among 1,500 targets, arc and socket mode, `melee_step` timed alone at 1 and the default thread count, the world hash equal across both, `target/melee-bench-<os>.json`. Run it with `cargo test -p ludion-engine --release --test it -- melee_bench --ignored --nocapture`. Owed: runs on both pinned machines; no budget entry until then.
- **07 perf** — attackers fanned out over `par_join_fold` (decision 11); one tick plan per attacker (a socket's eight probes reused as sub-step poses, no second probe pass); `PhysicsWorld::shape_queries` / `ShapeQueries` in `ludion-physics` (shape built and filter resolved once, one BVH walk per attacker per tick, every cast and overlap identical to the unprepared one); the hidden `MeleeStepCounters` resource; the bench gains a realistic load (about one fighter in four mid-swing) and exact sub-step counts in both modes. Hits, order, diagnostics and every hash unchanged, held by two pinned crowd oracles. Not done: a cheaper step rule — every candidate (a sagitta-based centre bound, for one) changes `N`, which moves fractions and can change hit sets. Leftover: the query-drift gate is not yet exercised at ≥2 threads on a socket swing. Owed: bench runs on both pinned machines.
