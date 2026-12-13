---
description: Cover places — where a body stands protected beside static colliders, and its moves
---

# Cover places: where a body can stand behind the static geometry

**Scope:** `CoverConfig`, `Engine::builder().cover`, `cover_update`, the `Cover` resource, `CoverSpot`, the
scene's `cover:` block and `--debug-draw cover`. Colliders and layers are `ludion docs physics` and
`ludion docs collision-layers`. The engine reports facts about geometry; **choosing where to stand is the
game's**: there is no score.

A **place** is a straight standing line along the side of static geometry: where a body's centre stands,
with the side ahead of it (`facing`). It has a **level** (how high it is protected), two **ends** (`a` left,
`b` right, and why each ends there), **openings** above the protected height, and **moves**: what a body can
do from it (lean, step out, see over, vault). A **spot** (`CoverSpot`) is a place's id plus metres along it.

The id is a hash of `a`, `b` and `facing`: it says where the place is. A floor or an opening that changes in
the middle keeps the id, so compare the whole `Place` to see a change. Along a side that bends slowly, ids
may change when something changes at one end.

## The loop

1. Configure: `.cover(CoverConfig { layers, ..CoverConfig::default() })`. Without it there is no `Cover`.
2. Schedule `.system("cover_update", cover_update)` **before** the systems that read cover.
3. Read the resource:

```rust
use ludion::prelude::*;

fn take_cover(world: &mut World, _ctx: &SystemCtx) {
    let here = [4.0, 0.0, -3.0]; // the body's feet
    let Some(cover) = world.resource::<Cover>() else {
        return;
    };
    let Some(spot) = cover.spot_at(here, 10.0) else {
        return; // nothing within 10 m
    };
    let stand = cover.position(spot).expect("the place exists");
    let place = cover.place(spot.place).expect("the place exists");
    // Walk to `stand`, then face `place.facing` ([x, z], toward the side).
}
```

`places()` lists all, `places_in(min, max)` those meeting a box. `spot_at` is the nearest point of any
place within the distance, `position(spot)` where the body stands there (`None` once the place is gone).
`Place` and `Moves` are in `ludion::cover`.

## Format

Metres and degrees. A value outside its range is `L4150`, at `/{field}` (`/cover/{field}` in a scene).

| field | default | what it sets, and why that value | valid |
|---|---|---|---|
| `layers` | `["default"]` | layers whose static bodies **offer** places, by body layer or `QueryLayers` | not empty, no empty or repeated name |
| `radius` | 0.4 | the standing body's radius: a standing adult | above 0 |
| `height` | 1.8 | its height: a standing adult | at least twice `radius` |
| `levels` | `low` 0.8, `high` 1.7 | the protected heights that have a name; less `level_tolerance`, each still hides its own sight point (0.7 crouched, 1.6 standing) | 1 to 8, unique names, ascending, above 0 |
| `level_tolerance` | 0.1 | how far under a level a height still counts, so bumps in the ground do not change a level | 0 or above, under the lowest level |
| `min_width` | 0.5 | the narrowest side that hides a body | above 0 |
| `max_face_tilt_deg` | 30 | past this lean from vertical a face is a slope, not a side | 0 to 80 |
| `max_slope_deg` | 45 | the steepest floor a walking body stands on | 0 to 80 |
| `step_height` | 0.35 | the highest rise a body steps over | above 0, under `height` less twice `radius` |
| `floor_gap` | 0.2 | space under a solid that still protects | 0 or above |
| `min_opening` | 0.3 | a smaller gap is too small to see through | above 0 |
| `join_gap` | 0.2 | the widest gap between two sides meant as one wall | 0 or above |
| `join_offset` | 0.05 | how far two such sides may be out of line | 0 or above |
| `join_angle_deg` | 10 | how far two such sides may differ in angle | 0 to 80 |
| `depth` | 1.0 | how far behind a side a solid still protects | above 0 |
| `station_spacing` | 0.25 | the farthest apart two probed points are: narrower features may be missed | above 0 |
| `lean_reach` | 0.8 | how far to the side a body brings its eyes and arms; 0: no lean | 0 or above |
| `over_height` | 1.3 | the highest protection a standing body sees over; 0: none | 0 or above |
| `sight_height` | 1.6 | a standing body's sight point: it sees over only where the opening above the side holds this height | above 0, at most `height` |
| `vault_height` | 1.2 | the highest obstacle a body vaults; 0: no vault | 0 or above |
| `vault_depth` | 1.0 | the deepest obstacle it vaults; 0: no vault | 0 or above |
| `vault_drop` | 1.0 | how far below its start it may land; 0: no vault | 0 or above |

`Cover::set_config` replaces the config; the next `cover_update` rebuilds.

## Rules

- **Only static colliders count.** A character, a sensor and anything that moves neither gives nor blocks cover.
- Statics off the named layers offer no place but still block and protect.
- The side of a triangle mesh faces the way its triangles wind: a one-sided fence gives cover on one side only,
  and an inside-out mesh loses its outer places.
- A place at least as wide as the body hides all of it. A narrower one leaves its edges out, by at most
  `radius - min(min_width / 2, radius)` on each side (0.15 m by default).
- A gap up to `join_gap` is closed, **and can still be seen through**; a wider one splits the place.
- A vault means a landing on the far side. Climbing onto an obstacle and standing there is not reported.
  No navigation link is made from a vault.
- A change to the statics is followed on the next tick: the places come from the physics of the last step.
- Every static change rebuilds the whole list, so batch large runtime changes.
- Places are derived state: never hashed, never saved.
- `L4151`: a name in `layers` is not a layer of the scene; the others still give places.
- `L4152` (warning): a layer is the source of no place though the scene has static bodies. Either none is on it,
  or none has a side at least `min_width` wide that reaches a level, with floor beside it.

## Seeing it: the scene block and debug draw

A scene may carry a `cover:` block, read only by the built-in hosts (`ludion render`, `ludion check-scene`);
a game's engine ignores it. Write only what differs from the defaults; `levels` replaces the list. It needs a
`physics:` block, and `--set` cannot reach it. A bad key, type or value is `L4150` at `/cover/...`; an
undeclared layer is `L4151` at `/cover/layers/{i}`.

```yaml
physics:
  space: free
  layers:
    - name: cover
cover:
  layers:
    - cover
```

`ludion render --scene examples/gallery/staged/cover-places.yaml --out cover.png --frames 2 --debug-draw cover`

A game sees the same lines from its own `Cover` under `--debug-draw cover`.

| part | lines |
|---|---|
| `cover:places` | the standing line along the floor in the level's colour (`low` amber, `high` green, then violet, yellow, pink, teal, brown, grey), a post at each end up to the protected height, an arrow toward the side |
| `cover:openings` | a cyan rectangle per opening, one `radius` ahead of the line |
| `cover:moves` | lean: magenta arrow out past the end at the level's height; step out: white arrow out on the floor; over: blue line at the protected height with forward ticks; vault: red line up, over and down to the landing |

At most 200,000 segments, whole places only; no distance cull.

## Gotchas

- A leaning face over a floor that climbs along it is cut into short places; under `min_width` it gives none.
- Features narrower than `station_spacing` may be missed, and a move can overlook anything thinner than 5 cm.
- A slatted wall whose gap falls exactly on a sampled height gives no side there.
- Room is tested for the standing body: a low side under a low ceiling gives no place.
- A window wider than `join_gap` but narrower than `min_width` splits the high place and gets no place of its own.
- Turned parts of a compound collider may not join: their places stop 1 cm short of each other.
- A high place ends one `radius` before a lower stretch; the low one runs to the boundary.

## Next

- `ludion docs debug-draw` — the categories and how to enable them.
- `ludion docs collision-layers` — declaring layers and `QueryLayers`.
- `ludion docs nav` — getting a body to a spot.
- `ludion docs scene-format` — the scene document.
