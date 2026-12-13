---
description: SolidView in ludion-physics — colliders posed about a local origin, and its probes
---
# physics-solid-view

**Scope:** `crates/ludion-physics/src/solids/`: the read-only view of posed solids and its probes. Hub: `ludion devdocs ludion-physics`.

## API

- `PhysicsWorld::solids(&SweepFilter) -> Vec<Solid>`: the solid colliders, ascending entity, world-space boxes. `layers` is the collider's membership bits OR its query-only mask (bit 0 with no layer table); `revision` is the one `static_bodies` reports; `hollow` is true for a triangle mesh only.
- `PhysicsWorld::solid_view(origin, &[SolidPick]) -> Result<SolidView, PhysicsError>`: the picked solids, each at its own pose or an override. Refuses, naming the entity: no body, a sensor, a second pick of one entity, a non-finite or non-unit pose.
- `PhysicsWorld::solid_pose(entity)`: the body's pose, translation and quaternion, without a `Transform`'s lost bits.
- `PhysicsWorld::solid_at(SolidPick) -> Result<Solid, PhysicsError>`: the `solids` entry for one body at its own pose or an override, bit for bit, refusing what `solid_view` refuses.
- `SolidView::slice(solid, height, min, max, out)`: the segments in which `y = height` cuts one solid, those with a point in the closed xz box, unclipped, `a` on the left seen from outside.
- `SolidView::floor_below(point, max_drop)`: the highest surface at or below the point; equal heights go to the more upright normal, then by normal value, then entity.
- `SolidView::floor_heights(min, max, max_slope_deg, out)`: the sorted, disjoint height intervals of the floor surfaces cut to a box: the faces `floor_below` accepts, no steeper than the limit, polygon-clipped, merged when they touch. Buried surfaces count, so it says where a floor can be. Cost is the triangles in the box.
- `SolidView::body_fits(feet, radius, height)`: room for an upright capsule, `FIT_SLACK` (1 mm) of reach allowed.
- `SolidView::blocked_heights(from, to, low, high, out)`: the sorted, disjoint height intervals that the solids cover in a vertical rectangle. The openings are the complement.
- `SolidView::side_cells(solid, cell, max_tilt_deg)`: the grid cells a face no flatter than the tilt limit can meet; a cell too many, never one too few; `None` for a heightfield.

No parry type is in a signature. `ludion-cover`'s `SolidSource` is the abstract form of the view's probes.

## Rules

- **Local origin.** Everything in a view is relative to `origin`, which is subtracted from each pose's translation before any vertex is touched; no world-space vertex is formed. Put it near what you probe.
- **Body poses.** A pose is the rigid body's, never `collider.position()`, which can be a step old. An override is a **body** pose: a character motor's body is its capsule's centre, not its feet.
- **Edge walls.** A terrain's invisible edge walls are not part of the view.
- **Winding.** A mesh triangle's `outward` comes from its winding; wind outward. `floor_below` takes either side.
- **A mesh is hollow.** It is its triangles only: a body wholly inside a closed mesh fits, and a rectangle wholly inside is clear.
- **Curved shapes are inscribed hulls** (cylinder, ball, capsule), about 5 mm inside the true surface; on a steep surface that is much more in height. `body_fits` alone uses the true ball and capsule.
- **No collider-level casts.** A cast returns one hit per collider; each probe walks hull faces and triangles.

## Invariants when changing it

- Heightfield triangles come from `triangles_at` over the clamped `unclamped_elements_range_in_local_aabb`. `map_elements_in_local_aabb` computes a shared vertex two ways and leaves seams.
- A cut is interpolated from the end below the plane to the one above, and floor coverage uses edge functions accepted at zero, so neighbours agree bit for bit.
- Box tests only cull, loosened by `margin`; the exact test decides. Traversal order reaches no output, and every tie is broken by value.
- parry merges nearly coplanar triangles of a convex hull into one face, whose corners can be millimetres off its plane; `Hull::merged_face` splits it back.
- Building a view walks no triangle: grid bounds come from the stored local box.

## Verify

```
cargo test -p ludion-physics solid
```
