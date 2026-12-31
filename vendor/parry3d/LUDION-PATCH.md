# parry3d 0.30.2, modified by Ludion

This is parry3d 0.30.2 (Apache-2.0, Dimforge) with sixteen source files changed and its manifest adapted, as Apache-2.0 §4(b) requires
stating. Everything else is byte-identical to the crates.io release; the license is `LICENSE-APACHE`.

**Changed:**
- `src/query/ray/ray_heightfield.rs`, the dim3 `RayCast for HeightField`'s `cast_local_ray_and_get_normal`: the start cell is
  re-seated right after `cell_at_point`.
- `src/partitioning/bvh/bvh_validation.rs` (`Bvh::check_snapshot`, its depth limit and `check_leaf_ids`) and
  `src/utils/vec_map.rs` (`VecMap::len_matches_contents`, `slots`).
- Shape checks, one `check_snapshot` in each type's own file: `src/utils/array2.rs`, `src/shape/heightfield3.rs`,
  `src/shape/trimesh.rs`, `src/shape/convex_polyhedron.rs`, `src/shape/compound.rs`.
- Contact cache checks: `ContactManifoldsWorkspace::check_snapshot` in `src/query/contact_manifolds/contact_manifolds_workspace.rs`,
  `check_places` in `mod.rs` beside it, and one method in each of `contact_manifolds_trimesh_shape.rs`,
  `contact_manifolds_heightfield_shape.rs`, `contact_manifolds_heightfield_composite_shape.rs`,
  `contact_manifolds_composite_shape_shape.rs` and `contact_manifolds_composite_shape_composite_shape.rs`.
- `src/shape/shared_shape.rs`: the decoder's nesting limit.

The exact change is `LUDION-PATCH.diff`. `Cargo.toml` is the fork's manifest:
the package is `ludion-parry3d` (the lib keeps the name `parry3d`), a member of Ludion's workspace,
with its features cut to the ones Ludion builds and upstream's test, bench and example targets not
built, as `vendor/rapier3d/LUDION-PATCH.md` describes for rapier3d. `Cargo.toml.orig` is removed:
cargo reserves that name in a package's source.

It reaches every build through rapier3d's path dependency on it (`vendor/rapier3d/Cargo.toml`), not a
root `[patch]`.

**Why (snapshot checks):** a tree read from damaged bytes can name nodes and leaves it does not hold, or chain deep enough to
overflow the stack in the recursive refit and traversals. `check_snapshot` walks it with an explicit stack and returns an error
where `assert_well_formed_topology_only` would panic. rapier3d's `PhysicsWorld::check_snapshot` calls it.

A shape or a contact cache read from damaged bytes can name vertices, faces, cells and manifolds it does not have, and a later
step or query indexes them without a test. Each `check_snapshot` is read-only, linear and without recursion, and refuses
nothing a live world writes. A shape nested without end would overflow the stack while it is decoded, before any of that, so
`SharedShape`'s `Deserialize` counts its depth per thread and fails past 16 (with `std`; accepted bytes are the same).

**Why (rays):** `cell_at_point` divides by the cell size, but `triangles_at` and the cell walk put boundaries
at `x_at`/`z_at`, so on a grid line the two disagree by an ulp and the ray starts in a cell whose
triangles stop short of it. A ray with no x or z motion never walks across that axis, so it never
reaches the right cell: a vertical ray through a vertex or along an edge missed (about half the
vertices of a 151x41, 2 m grid). The patch moves the start cell along `x_at`/`z_at` with exact
comparisons, clamped to the real cells.

**Cross-arch:** only comparisons and the arithmetic `x_at`/`z_at` already use; no new rounding.

**Residue:** an oblique ray lying in a grid plane can still miss on a shared edge or vertex, from f32
rounding in the triangle test, which has no tolerance (282 of 46488 for in-plane rays travelling along
x in `ludion-physics/tests/queries.rs`).

**Re-apply** onto another release: `patch -p1 < LUDION-PATCH.diff` (or `git apply`) from the
release's root; if it does not apply, port the ray hunk, the snapshot checks, the nesting limit and the manifest by hand, then regenerate the diff with
`diff -u --strip-trailing-cr`.

Upstream: not reported.
