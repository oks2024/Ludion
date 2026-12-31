# rapier3d 0.35.3, modified by Ludion

This is rapier3d 0.35.3 (Apache-2.0, Dimforge) with twenty-six files changed, one added and `Cargo.toml.orig` removed, as Apache-2.0 §4(b) requires
stating. Everything else is byte-identical to the crates.io release; the license is `LICENSE-APACHE`.

**Changed:**
- `src/dynamics/solver/joint_constraint/joint_constraint_helper.rs`, the dim3 branches of
  `JointConstraintHelper::limit_angular` and `JointConstraintHelper::motor_angular`.
- `src/dynamics/rigid_body_components.rs`, the angular sleep gate in `RigidBodyActivation::update_energy`.
- `src/pipeline/physics_pipeline/mod.rs` (`join_deferred_bvh_optimize`, new `wait_helping_pool`, new `PhysicsPipeline::prime` and `last_step_used_prime`,
  the spawned optimize's `Result` channel, the panic test hooks) and
  `src/pipeline/physics_pipeline/solve.rs` (a comment, the spawned optimize's `catch_unwind`, the panic test hooks).
- `src/dynamics/solver/staged_island_solver/sync.rs` (`poisoned`, `first_panic`, `poison`, `take_panic`, the check in `sync`, a test hook) and
  `src/dynamics/solver/staged_island_solver/init.rs` (`run_caught` around every worker, the re-raise after the scope, a test hook).
- `src/pipeline/physics_pipeline/substep.rs` (the detect phase of `step_inner` becomes `detect_phase`, which a primed step skips),
  `src/pipeline/physics_world.rs` (`PhysicsWorld::prime`), and the pending-change helpers `has_pending_changes` in
  `src/dynamics/rigid_body_set.rs`, `src/geometry/collider_set.rs`,
  `src/dynamics/joint/impulse_joint/impulse_joint_set.rs` and `src/dynamics/joint/multibody_joint/multibody_joint_set.rs`.
- `src/dynamics/joint/impulse_joint/impulse_joint_set.rs` again (`PendingIslandEdits`, `pending_island_edits`,
  `set_pending_island_edits`) and `src/dynamics/joint/impulse_joint/mod.rs` (its export).
- `src/geometry/collider.rs` (`set_friction`, `set_restitution`) and
  `src/geometry/collider_components.rs` (`ColliderChanges::MATERIAL`).
- Snapshot checks: `PhysicsWorld::check_snapshot` in `src/pipeline/physics_world.rs` calls one `check_snapshot` per type, each in
  the type's own file: `src/data/arena.rs`, `src/data/graph.rs`, `src/geometry/interaction_graph.rs`, `src/geometry/collider_set.rs`,
  `src/geometry/broad_phase_bvh/mod.rs`, `src/dynamics/rigid_body_set.rs`, `src/dynamics/joint/impulse_joint/impulse_joint_set.rs`,
  `src/dynamics/island_manager/manager.rs` and `persistent.rs`, and the new `src/geometry/narrow_phase/snapshot_check.rs`
  (declared in `narrow_phase/mod.rs`). `src/geometry/narrow_phase/solver_graph.rs` and
  `src/dynamics/solver/solver_contact_graph.rs` let it read the solver's selection and buckets.
- `src/geometry/contact_pair.rs` (`ContactPair::workspace_kind`, which the tests read).
- `Cargo.toml` is the fork's manifest. The package is `ludion-rapier3d` (the lib keeps the name
  `rapier3d`), a member of Ludion's workspace, so `cargo package --workspace` verifies it with the crates
  that depend on it and it can be published beside them. The `parry3d` dependency is `ludion-parry3d`
  by path (`path = "../parry3d"`): a consumer never sees a root `[patch]`, so this is how the parry3d
  patch reaches it (and keeps one parry3d in the build). The features are cut to the ones Ludion
  builds, the dropped ones kept in `check-cfg`, so `--all-features` is the shipped set and never meets
  the `simd8` + `enhanced-determinism` `compile_error!`. The `parry3d` dependency leaves default
  features on: a workspace build turns them on for a member anyway, and a second feature set means a
  second build. Upstream's test, bench and example targets are
  not built (`[lib] test = false`, `doctest = false`; only the three dev-dependencies the in-source
  tests name remain, so `clippy --all-targets` compiles them). Clippy lints are allowed: Ludion does
  not restyle upstream code. The description, documentation, repository and docs.rs features name
  the fork.
- `Cargo.toml.orig` is removed: cargo reserves that name in a package's source.

The exact change is `LUDION-PATCH.diff`.

**Why (joints):** both rows measure an angle from the relative rotation `q = (w, q_i, q_j, q_k)` of the two
joint frames but use the bare frame-1 axis as the jacobian, so on a ball joint swung about several
axes the row's velocity target disagrees with the angle it corrects, and its bias is fed back as
energy. A resting limited ragdoll gained energy from it and never slept.

**Why (material):** contact recycling skips the full pair update while the relative pose barely moves, and
the friction/restitution combine lives in that update, so a material edit on a resting pair was never
read. `set_friction`/`set_restitution` now flag `MATERIAL` (not recycle-safe) when the value actually
changes; an equal write flags nothing.

**Why (sleep):** a body with colliders sleeps only while `|ω| < π/2`, a gate hard-coded in `update_energy` that
`angular_threshold` never reached (rapier's default is 0.5). A limp ragdoll's shins rock at about 1.6 rad/s, so it
never slept inside a tick budget. The gate is now `|ω| < max(π/2, angular_threshold)`: every default body is
bit-identical, a negative threshold still means never sleep, and a body opts in by raising `angular_threshold`.
`max` is exact, so results stay cross-architecture exact.

**Why (deferred join):** the broad phase `rayon::spawn`s its deferred BVH optimize, which from a pool worker
lands on that worker's own deque, and rayon may wake no sibling for a local push. The join then blocked that worker in
a plain `recv`, stranding the task: `step()` hung at 0% CPU. The join now runs pool jobs (`rayon::yield_now`) until
the task arrives, so the waiter executes it itself. The tree is identical, only the executing thread changes. Upstream: not reported.

**Why (prime):** the first step of a freshly loaded scene pays its whole detect phase (user changes, broad and narrow phase: about
7 ms of a 1,300-body settle step in a town-sized scene) on top of the solve, inside the frame the scene appears in. `PhysicsPipeline::prime`
runs that phase early, at scene commit, inside the pipeline's own pool, joins the deferred BVH optimize, and records the `dt` and the CCD
scene-changed signal it computed. The next `step` skips the phase (and keeps the prime's quarantine) only when its `dt` equals the recorded
one and no body, collider, joint wake-up, island join or island event is pending; otherwise it drops the record and detects as before.
Unprimed pipelines run exactly the old code, so results are bit-identical either way; the tree the join leaves is the one the step's own
join would. `last_step_used_prime` reports whether the last step skipped its detect phase. Upstream: not reported.

**Why (panic):** a panic in a solver worker left its claimed units unfinished, so its stage never advanced and every
other worker spun for good: `step()` hung. A panic in the spawned BVH optimize, a detached rayon task, aborted the
process. Now each worker runs in `catch_unwind`; the first panic is kept, a flag (read only by a worker that has
already spun long enough to yield) takes the waiting workers out without running the panic hook, and the caller
raises the kept panic once every worker has left. The optimize sends its panic back through its channel, and the join
raises it. A step that does not panic computes the same results. `arm_solver_panic` and `arm_detect_panic`, built only
with debug assertions, inject the panics `ludion-physics` tests with. The half-stepped sets are the caller's to
drop, and `ludion-physics` drops them. Upstream: not reported.

**Why (pending island edits):** a joint added, removed or broken queues an island edit that the next step drains, and the
queue is `serde(skip)`. A snapshot taken in between (the tick a joint breaks, or a frozen tick) restored with the islands
of the old joint set, so bodies slept or woke unlike the uninterrupted run. The set now hands the queue out and takes it
back, and `ludion-physics` saves it beside the body; the set's own serialized form is unchanged. Upstream: not reported.

**Why (snapshot checks):** a world decoded from damaged bytes held indices and links the step uses without testing them, so
it panicked, hung, ran out of memory or raced two solver threads on one body, at the next step or later. `check_snapshot`
refuses it before anything is indexed, at a cost linear in its size, without recursion. It refuses nothing a live world
writes, so it skips what is legally stale between steps (dead handles in lists and island links, change flags, tree bounds,
NaN). A collider's modified flag is not held against the list: a quarantine at the end of a step leaves one behind. A pair's
contact cache is checked against its manifolds (`ludion-parry3d`'s `ContactManifoldsWorkspace::check_snapshot`); the shapes
themselves are `ludion-physics`'s to check. It changes no state and no serialized form. Upstream: not reported.

**Formulas** (`ω` the relative angular velocity in frame-1 coordinates, `(i, j, k)` cyclic):
- limit angle `θ = 2·atan2(q_i, w)`: `θ̇ = ω_i + [(w·q_k + q_i·q_j)·ω_j + (q_i·q_k − w·q_j)·ω_k] / (w² + q_i²)`
- motor angle `2·asin(q_i)`: `θ̇ = (w·ω_i + q_k·ω_j − q_j·ω_k) / √(1 − q_i²)`

The denominators are floored at `1e-4`. dim2 and every other row are untouched. Only correctly
rounded SIMD arithmetic is used, so results stay cross-architecture exact.

**Re-apply** onto another release: `patch -p1 < LUDION-PATCH.diff` (or `git apply`) from the
release's root; if it does not apply, port the two joint formulas, the
three small material edits, the one-line sleep gate, the prime (the `detect_phase` split, `prime`, the pending-change helpers), the pending island edits, the panic handling,
the snapshot checks and the manifest by hand, then regenerate the diff with `diff -u --strip-trailing-cr`.

Upstream: not reported.
