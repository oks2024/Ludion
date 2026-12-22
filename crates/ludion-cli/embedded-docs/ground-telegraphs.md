---
description: GroundMarker — analytic disc, segment, ring and wedge (vision cone) ground telegraph, style
---

# Ground telegraphs: `GroundMarker`

**Scope:** `GroundMarker` — a flat disc, capsule, ring or wedge lying in the entity's local XZ plane, for an
area-of-effect landing zone, a charge-line indicator or a wireframe vision cone. Registering and defaulting it, and the rest
of the built-in visual set, are `ludion docs components`; the surfaces it never carries a material
for are `ludion docs materials`.

## Format

```yaml
GroundMarker:
  shape:
    type: disc        # or: type: segment, length: 8.0, width: 2.0
    radius: 3.0
  # A vision cone instead:
  # shape: { type: wedge, half_angle_deg: 30.0, outer_radius: 7.0, inner_radius: 3.0, fill: 0.5 }
  color:   # linear RGBA, HDR-capable, both fields have defaults
    - 1.6
    - 0.2
    - 0.1
    - 0.55
```

`shape` is `type: disc { radius }`, `type: segment { length, width }` (local +X is the segment's
length axis) or `type: wedge { half_angle_deg, outer_radius, inner_radius, fill, grid_spacing,
outer_profile }`;
`type: ring { radius, thickness, fill, dashes }`; `color` is linear RGBA. Default shape is a unit-radius disc, default color opaque
white — an empty `GroundMarker: {}` draws something rather than nothing, the same posture as
`Sprite`/`Mesh`. Every shape dimension must be strictly positive and finite: `L2106`.

## Rules

- **Every dimension is the marker's maximum extent**, further multiplied by the entity's uniform
  `Transform.scale.x` — a telegraph filling in as its warmup counts down is a per-frame scale write
  (the countdown-`f32` idiom), never a re-authored shape.
- **A wedge is a wireframe sector**: apex at the entity origin, facing local +X, outline plus a polar
  grid (arcs every `grid_spacing` metres, default 1; spokes spaced so cells are about square at the
  rim) over a mostly transparent interior. `inner_radius` (default 0 = none) adds a range arc (or, with a two-zone cone, the inner zone's range);
  `fill` (default 0) is the fraction of `outer_radius` filled from the apex — write it per frame as
  suspicion rises. `half_angle_deg` and `fill` are never scaled by `Transform.scale.x`; the radii and
  `grid_spacing` are. Line widths and opacities default to the original look and are
  tuned by `style` (below). A wedge is clipped by walls only with a `GroundMarkerClip` (below).
- **The marker's lift off the ground is a fixed engine constant, not an authored field** — no scene
  picks an offset, so a marker lying flush on a floor never z-fights the geometry it marks.
- **Draw order without `layer`: after opaque meshes, before sprites and text.** A marker sits on the
  ground and never occludes a sprite standing on it, but an opaque mesh standing on the marker
  occludes the marker where it stands. `layer` moves it among the sprites (below).
- **Color is linear RGBA; a value above `1.0` rides the bloom chain** exactly like an emissive
  mesh — how urgency reads at a glance. Alpha multiplies the marker's analytic coverage, so it is the
  marker's overall opacity.
- **A `GroundMarker` is always the analytic SDF primitive**, never voxel- or mesh-doc-backed, so
  `Mesh.emissive`'s inertness on palette/mesh-doc materials (`ludion docs materials`) does not apply
  to it.

## Over a tilemap: `layer`

`layer: 1` gives a marker a place in the sprite order, with `Sprite.layer`'s meaning (`i16`, default
absent): tactics ranges, selection rings, telegraphs, vision cones over a 2D floor.

- **Absent:** drawn after opaque meshes and sky, before blended meshes, rain and every sprite.
- **Present:** layers ascend, and **within one layer a marker draws below that layer's sprites and
  tilemap cells**. A marker on `layer: 0` is under a default-layer `Tilemap`: go one above the floor,
  and keep what stands on it higher than the marker or on the marker's own layer.
- A layered marker draws after blended meshes and rain, even at a negative layer; still before
  particles, trails and text, depth-tested against opaque meshes and writing no depth.
- Markers sharing a layer keep ascending `EntityId` order. The marker never moves.

**In an XY world** (floor and sprites on XY, camera looking down -Z) turn the marker onto the plane
with `rotation: [90.0, bearing, 0.0]`: local +X then points `bearing` degrees counter-clockwise from
world +X, and local +Z points down (-Y) at bearing 0. The fixed 0.01 lift is along world +Y, so here
it is an in-plane shift.

```yaml
GroundMarker:
  layer: 1        # above a Tilemap at 0, below sprites at 4
  shape: { type: wedge, half_angle_deg: 45.0, outer_radius: 10.0 }
```

## Two-zone cones

`inner_half_angle_deg` on a wedge adds a narrower inner sector reaching `inner_radius`, outlined and
tinted by `GroundMarker.inner_color` (default: `color`) with its interior at `style.inner_alpha`. It
replaces the full-width inner arc. Absent, the wedge is the single-zone one, drawn identically.

## Per-bearing reach: `outer_profile`

`outer_profile: [4.0, 7.0, 7.0, 3.5]` on a wedge (a YAML list, at most 64 entries) gives the outer edge
its own radius on each bearing — a vision cone that reaches as far as sight does there.

- **Bins** are spaced evenly across the arc, the first and last on the two edges (the first at
  `-half_angle_deg`, local `z < 0`), linearly interpolated; one entry is a constant. A bearing's angle
  is `atan2(z, x)`. `OuterProfile::new(&radii)` and `radius_at` are the Rust form.
- **`outer_radius` stays the bound:** every entry is in `(0, outer_radius]`. The grid arcs and spoke
  count keep using it. Entries scale with `Transform.scale.x` like it.
- The outline, radial edges and inner zone follow the profile (the zone never pokes past a short
  bearing), and `fill` is the fraction of the **local** reach. One radius per bearing: a gap before a
  farther lit patch draws as covered. Sharp corners can overshoot by a pixel or two.
- **With a `GroundMarkerClip`**, each bearing takes the nearer of the cast and the profiled reach, and
  `ground_marker_profile` returns the same. A profile write recasts nothing.
- **Absent or empty is the plain wedge**, as is a profile with every entry equal to `outer_radius`:
  the same pixels.

## Drawing a true reach

`zone_reach(world, guard, zone, class, bins, |point| visibility)` gives a sight zone's reach per
bearing (`ludion docs perception`), or `None` if it cannot answer (see its rustdoc).

- **Bearings** are the wedge's bins about the zone's horizontal facing `f`: turn the marker so local
  +X lies on `f`, with `half_angle_deg` the zone's.
- Pass the result to `OuterProfile::new`; set `outer_radius` to its largest entry.
- **A superset at sample resolution:** every sampled point the zone sees is inside the reach; a lit
  feature narrower than `ZONE_REACH_STEP_M` (0.25 m) can fall between samples. It overshoots by at
  most a step; a lit pool beyond shadow counts. With no `visibility_clamp`, a bright spot past where
  the march ends is missed.
- **Cost:** one closure call per step per bin, at the eye's height (it may sample another).
  Read-only; ignores blockers (clip those).

## Rings

`shape: { type: ring, radius: 3.0, thickness: 0.2 }` is a band ending at `radius` — a noise or
footprint telegraph. `dashes: N` breaks it into N dashes; `fill` (fraction of `radius`) fills the
interior from the centre at `style.fill_alpha`. `radius` and `thickness` scale with `Transform.scale.x`.

## Style

`style:` is optional and partial — an absent field takes its default.

| field | default | read by |
| --- | --- | --- |
| `outline_px` | 1.5 | wedge |
| `grid` (`polar`/`none`) | polar | wedge |
| `grid_px` | 1.0 | wedge |
| `grid_alpha` | 0.45 | wedge |
| `interior_alpha` | 0.06 | wedge |
| `inner_alpha` | 0.12 | wedge (two-zone) |
| `fill_alpha` | 0.30 | wedge fill, ring `fill` |
| `flicker` | 0 | every shape |

## Flicker

`flicker` in `[0, 1]` drops that fraction of the marker's pixels, re-rolled every sim tick. The seed is
the entity and the sim tick, so a replay shows the same pattern; it is render-only and never hashed.

## Line-of-sight clip

A `GroundMarkerClip` beside a `disc`, `ring` or `wedge` clips the marker by the walls its apex can see:

```yaml
GroundMarker: { shape: { type: wedge, half_angle_deg: 40.0, outer_radius: 9.0 } }
GroundMarkerClip: { bins: 128, layers: [sight_blocker], partial_layers: [low_cover] }
```

| Field | Default | Meaning |
| --- | --- | --- |
| `height` | 1.6 | Ray height above the entity origin, world units. |
| `bins` | 96 | Rays across the arc (the full circle for a disc or ring), 8 to 512. |
| `layers` | every layer | Layers whose colliders clip the marker. |
| `partial_layers` | none | Layers that dim what lies behind them instead of clipping. |
| `partial_alpha` | 0.35 | Coverage multiplier behind a partial hit, `[0, 1]`. |
| `dynamic` | false | Also cast against dynamic colliders, every extract. |

- **Extract casts the profile** at render time and the renderer clips the fill radially, interpolating
  between bins. It is derived and render-only: never hashed, snapshotted or recorded, so a replay and
  a restored run draw the same picture. `ludion render` needs no `--frames`: the cast sees the scene's
  static colliders at tick 0.
- **Static-only is cached.** With `dynamic: false` the profile is held until the marker's pose, shape,
  spec or any static collider changes (an exact key, not a tolerance). `dynamic: true` recasts every
  extract (`bins` rays, twice with `partial_layers`), so use it for the few markers that must see movers.
- **The marker's own root collider never clips it** (the cast skips the hierarchy root).
- **One cast, shared with sight.** `visibility_profile(&physics, &ProfileQuery)` is the same batched
  `first_hits` call; `ground_marker_profile(world, id)` returns what the renderer would draw, uncached.
  Sight (`ludion docs perception`) builds its filters the same way (`include_set` of the layer names) but
  does not read profiles.
- **Flat ground only:** the profile is a range per bearing in the marker's XZ plane, not a projection
  onto stairs or slopes.
- A segment has no apex: `L2342`, drawn unclipped. Bad `bins`, `height` or `partial_alpha`, an undeclared
  layer, or a clip with no `GroundMarker`: `L2342`. A clip in a world with no physics: `L2343`.

## Gotchas

- A non-positive or non-finite `radius`/`length`/`width` is `L2106` at the field — the same posture
  as other strictly-positive shape dimensions in the engine.
- A wedge needs `half_angle_deg` in `(0, 180]`, `inner_radius` in `[0, outer_radius)` and `fill` in
  `[0, 1]`: `L2113`. A `DropShadow` authoring `type: wedge` is `L2113` too.
- An `outer_profile` over 64 entries is `L2113` at `/shape/outer_profile`; an entry that is non-finite,
  `<= 0` or above `outer_radius` is `L2113` at `/shape/outer_profile/<i>`.
- A ring needs `thickness` in `(0, radius]` and `fill` in `[0, 1]`: `L2340`; a `DropShadow` authoring
  `type: ring` is `L2340` too. A `style` pixel width not positive, or an alpha/`flicker` outside `[0, 1]`:
  `L2341` at `/style/<field>`. An `inner_half_angle_deg` outside `(0, half_angle_deg]`, or without a
  positive `inner_radius`, is `L2113`.
- Keep `width <= length` on a segment: past that point the rounded-box SDF stops growing with
  `width` and narrows into a lens instead (a true disc only exactly at `width == length`).
- `cargo run -p ludion --example ground_marker` animates a charge telegraph's fill by writing
  `length`, never `Transform.scale` — the shape field is the animated value, the scale is a whole-
  footprint multiplier that would shrink `width` right along with it.

## Next

- `ludion docs components` — declaring components, drift safety, and the built-in visual set.
- `ludion docs materials` — the three material scalars, and why `GroundMarker` doesn't carry them.
- `ludion docs post-processing` — the bloom chain a bright marker color feeds.
- `ludion docs drop-shadow` — a marker is a telegraph; `DropShadow` is the depth cue, and a marker draws on top of one.
- `ludion docs decals` — textured marks projected onto any surface; a marker draws on top of a decal.
