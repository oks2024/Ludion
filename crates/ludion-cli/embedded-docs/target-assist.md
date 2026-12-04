---
description: Target help — choose, keep and switch an attack target per hero, clear-view rays, turning toward it
---

# Target assist: each hero picks, keeps and switches one attack target

**Scope:** the opt-in `TargetAssist` component on a hero, the game-written `TargetAssistInput`, the
engine-written `TargetAssistState`, the `target_assist_step` system and the `turn_toward` helper.
Candidates and `SpatialVolume.layers` come from `ludion docs spatial-3d`; `blocked_by` names are
physics layers (`ludion docs collision-layers`); AI sight is `ludion docs perception`, not this; the
yaw convention is `ludion docs camera`'s.

## The loop

1. **Opt in.** `Engine::builder().components(ludion::target_assist::register)` registers the three
   components. A game that never calls it keeps its registration order and `WorldHash`. The types
   live in `ludion::target_assist`, not the prelude.
2. **Schedule** the game's controls → `spatial3d::rebuild::<Transform, TransformHierarchy>` →
   `target_assist_step` → the game's facing and attack. Nothing runs the step implicitly.
3. **Set up a hero:** `Transform` + `TargetAssist`. Targets carry `Transform` + `SpatialVolume`
   on a layer in `candidate_layers`; blockers carry a `Collider` on a layer named in `blocked_by`.
4. **Each tick** the controls write `TargetAssistInput` (a world x/z stick, through the camera yaw);
   the step writes `TargetAssistState`; the game reads `target` and calls
   `turn_toward(origin, yaw, target_pos, deg_per_s, ctx.dt)` to feed its motor or `Transform`.
5. **Co-op:** one `TargetAssist` per hero. Each hero chooses on its own, so two heroes can hold
   different targets or the same one.

The runnable game is `cargo run -p ludion --example target_assist`: a fan of dummies, one behind a
wall, a scripted stick, a switch, and the hero turning at 180°/s.

## Format

`TargetAssist` (authored; every field optional, every invalid value is `L1345` at its JSON Pointer,
and every float must be finite):

| field | default | range | meaning |
| --- | --- | --- | --- |
| `max_distance` | `4.0` | > 0 | 3D reach in metres, inclusive |
| `max_angle_deg` | `60.0` | (0, 180] | half-angle of the aim cone, inclusive |
| `angle_weight` | `1.0` | ≥ 0 | weight of the angle term in the score |
| `distance_weight` | `0.5` | ≥ 0 | weight of the distance term in the score |
| `keep_margin` | `0.25` | ≥ 0 | score bonus of the kept target |
| `keep_angle_slack_deg` | `10.0` | ≥ 0 | degrees added to the cone for the kept target only |
| `keep_distance_slack` | `0.5` | ≥ 0 | metres added to the reach for the kept target only |
| `max_view_checks` | `3` | 1 to 64 | most clear-view rays per hero per tick |
| `max_candidates` | `256` | 1 to 4096 | safety cap on candidates scored per hero per tick |
| `candidate_layers` | `1` | ≠ 0 | `spatial3d` layer mask a target's `SpatialVolume` must share |
| `blocked_by` | `[]` | declared layers | physics layers that hide a target; empty means no view test |
| `eye_height` | `1.0` | finite | the ray starts this far above the hero's origin |
| `target_height` | `1.0` | finite | the ray aims this far above the target's origin |

`TargetAssistInput` (game-written):

| field | meaning |
| --- | --- |
| `stick` | `[x, z]` world direction; only its bearing counts. `null` aims along the facing |
| `switch` | `left` or `right`: one-shot, cleared by the step once read |

`TargetAssistState` (engine-written): `target` (the pick, `null` when nothing qualifies) and
`view_checks` (rays the last tick spent).

## Rules

- **Aim:** the stick when it is finite and `x² + z² ≥ 1e-6`, else the hero's facing (its rotated
  −Z). Yaw 0 looks along −Z; positive yaw turns left.
- **Gates:** a target passes when its position is finite, its 3D distance is ≤ `max_distance` and
  its horizontal angle off the aim is ≤ `max_angle_deg`. A target straight above or below counts as
  angle 0.
- **Score**, lower wins: `angle_weight·|angle|/max_angle_deg + distance_weight·dist/max_distance`.
- **Keep:** the previous pick scores `score − keep_margin`, so a challenger must beat it by more
  than the margin, and its gates widen by `keep_angle_slack_deg` and `keep_distance_slack`. Inside
  the slack it still scores against the plain cone and reach, so a term may exceed 1.
- **Lazy clear view:** passing targets are tried in `(score, kept first, entity)` order, one ray
  each, at most `max_view_checks` per hero per tick; the first clear one is the pick. The kept
  target's ray counts like any other. With empty `blocked_by` no ray is cast, but the first
  candidate still counts as one check. All hidden within the budget means no target this tick.
- **Candidates:** every live entity whose `SpatialVolume` shares `candidate_layers` within
  `max_distance + keep_distance_slack` of the hero, the hero itself excluded. Over
  `max_candidates`, the nearest are kept; the kept target is re-added when it was cut and is still
  alive on `candidate_layers`.
- **Death:** a kept target that died or despawned, even between the rebuild and the step, drops
  that same tick and a new pick is chosen.
- **Switch:** with a kept target, `switch` takes the next target by bearing relative to the current
  one: `left` counter-clockwise from above (`rel > 0`), `right` clockwise (`rel < 0`), nearest
  bearing first, then distance; the reach applies, the cone does not. **A target exactly behind
  the current one (`rel = ±180°`) counts as `right`.** No clear target on that side keeps the
  current one. Without a kept target, `switch` is a plain choose.
- **Determinism:** heroes run serially in entity order, ties go to the lower entity, and every pick
  is a function of the index, the last physics step and the previous state — identical at any
  thread count, on rerun and after a restore.
- **`L1345`** also fires at runtime, once per hero, when `blocked_by` names a layer missing from
  `physics.layers`; that hero gets no target until it is fixed.
- **`L1346`**, once per session: the step ran with no `Index3d` because `spatial3d_rebuild` is not
  scheduled before it; the step does nothing.

## Gotchas

- **The ray** runs from `origin + eye_height` to the target's world translation `+ target_height`.
  A hit within 0.01 m of the aim point does not block, so the floor under a target and its perch
  are contact, not cover. A single `target_height` means a short target behind a low wall can read
  as visible.
- **Child colliders block.** The ray skips the hero's collider and the target entity's own, but not
  colliders on either one's child entities. Put the collider on the root entity, or put child
  colliders on a layer outside `blocked_by`.
- **The step reads the last completed physics step.** On the first tick after a scene load the
  scene's colliders are not in the physics world yet, so every ray is clear: the example spawns its
  hero after one tick, which is when its hidden dummy stopped being picked.
- **`max_candidates` is a safety cap,** not a tuning knob: every live target inside
  `max_distance + keep_distance_slack` is scored until it bites.
- **`candidate_layers` is a `spatial3d` bitmask; `blocked_by` holds physics layer names.** They are
  unrelated.
- **A hero without `Transform` is not processed.** Its world pose composes through `Parent`.
- **The step never rotates the hero.** `turn_toward` is the game's call; it turns the short way by
  at most `deg_per_s · dt` and returns the exact bearing once within one step. `yaw_toward` and
  `wrap_deg` (to `[-180, 180)`) are its building blocks.
- **Meant for player heroes.** The step is serial per hero and no bench covers thousands of AI
  users; AI targeting belongs to `ludion docs perception`.

## Next

- `ludion docs spatial-3d` — the index the candidates come from, and `SpatialVolume.layers`.
- `ludion docs collision-layers` — declaring the layers `blocked_by` names.
- `ludion docs input` — the actions a game maps to the stick and the switch.
- `ludion docs motor` — turning and moving the hero with the yaw `turn_toward` returns.
- `ludion docs perception` — sight and awareness for AI.
