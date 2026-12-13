---
description: Cover places — where a body stands protected beside static and resting colliders, and its moves
---

# Cover places: where a body can stand behind the geometry

**Scope:** `CoverConfig`, `Engine::builder().cover`, `cover_update`, the `Cover` resource, `CoverSpot`,
bodies that move (`CoverRest`), `cover_candidates` and `cover_neighbours`, the scene's `cover:` block and `--debug-draw cover`. Colliders and layers are `ludion docs physics` and
`ludion docs collision-layers`. The engine reports facts about geometry; **choosing where to stand is the
game's**: there is no score.

A **place** is a straight standing line along the side of static or resting geometry: where a body's centre stands,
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

## Choosing a spot: candidates and neighbours

Two reads any system can make; they report facts and **never a score**.

`cover_candidates(world, &CoverRequest)` gives the spots in a region, each tested against every threat and posture.
`CoverRequest::new(from, min, max, threats, postures)` takes the required fields: distances are measured, and the
route search starts, at `from`; a `CoverThreat` is an `eye` and the `entity` whose own collider never blocks it;
a posture is 1 to 8 `SightPoint`s. Set `body` to the asker, so its own collider hides nothing, and `spacing`
(1 m, at least 5 cm), `class`, `max_cost` (infinite) and `max_results` (16, at most 256) as wanted.

- **Spot frame.** A posture's points are in the spot's frame: origin at the feet, `-z` toward the side, `+x`
  from `a` to `b` (the convention of a `SightTarget` on a body facing the side). `Cover::sight_point(spot, offset)`
  gives a point in the world.
- **Spots and spacing.** A place is asked every `spacing` from `a`, and at `b`, so both ends, where leaning
  happens, are always candidates. Only spots inside the region count.
- `position`, `distance` (straight, from `from`), `over` (a standing body sees over the side here), `held_by`
  (the holder of a conflicting spot on the place; always `None`).
- **`exposure`** has one entry per threat and posture, `[threat * postures.len() + posture]`. Bit `i` of
  `hidden` is set when point `i` is blocked: a ray from the eye to the point against the point's `blocked_by`,
  the test perception makes. A point with an empty `blocked_by` is never hidden.
- **Lean.** `lean[0]` (past `a`) and `lean[1]` (past `b`) are `Some` only for the spot at that end of a place
  whose `moves.lean` allows it. The body stays at the end spot and its sight points move `lean_reach` out along
  the line, past the end; a point offset sideways keeps its offset. "Hidden standing, seen leaning left" is
  `hidden == all && lean[0] != Some(all)`.
- **Over** adds no ray: read it with a standing posture's mask.
- **Route cost.** With a `class` (`""` is the first nav class) and a nav grid, `cost` is the walking cost from
  `from` and a spot with no route within `max_cost` is dropped. Without a grid `cost` is `None` and nothing is
  dropped.
- **Order.** By distance, then place id, then `along`; spots are cut to `max_results` **before** any ray.

`cover_neighbours(world, spot, max_distance, class)` gives every other place within reach, one spot each: with a
grid the spot cheapest to walk to (sampled every grid cell) and `max_distance` bounds the cost; else the nearest
in a straight line. Ordered by cost (else distance), id, `along`.

Both read the places of the last `cover_update` and the colliders of the last physics step. A request they cannot
use is `L4153` at the pointer of the field.

**Budget** (inferred, not measured on a pinned machine): at most `max_results * threats * points * 3` rays, where
`points` is the sum over the postures; 16 results, 2 threats and 3 points with leans at the ends is about 150
rays, 25 to 75 µs on one thread. The route search is the larger part. It stops once the first `max_results`
reachable spots by distance are known, so it settles every node cheaper than the costliest of those: about 10k
for 30 m at 0.5 m cells, a few hundred µs. A spot without a route that sorts before the cut (nearer than the
last spot returned) still makes it walk all it can reach within `max_cost`. 40 agents a tick is a few ms with
costs, under 1 ms without. Keep the region tight. Ask for costs only when choosing, stagger the agents, and
bound `max_cost`.

An agent that hides crouched from one threat, preferring a spot it can lean out of, then the cheapest:

```rust
use ludion::prelude::*;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// An agent that wants cover from the eye at `threat`; `place` stays 0 until it has chosen.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy)]
struct Hider {
    threat: [f32; 3],
    place: u64,
    along: f32,
}

fn choose_cover(world: &mut World, _ctx: &SystemCtx) {
    let hiders: Vec<(EntityId, Hider, [f32; 3])> = world
        .query_ids::<(&Hider, &Transform)>()
        .map(|(id, (hider, transform))| (id, *hider, transform.translation))
        .collect();
    let posture = |height: f32| {
        vec![SightPoint {
            offset: [0.0, height, 0.0],
            blocked_by: vec!["default".to_string()].into(),
        }]
    };
    for (id, hider, from) in hiders {
        let threat = CoverThreat {
            eye: hider.threat,
            entity: None,
        };
        let mut request = CoverRequest::new(
            from,
            [from[0] - 15.0, from[1] - 1.0, from[2] - 15.0],
            [from[0] + 15.0, from[1] + 2.0, from[2] + 15.0],
            vec![threat],
            vec![posture(0.7), posture(1.6)], // crouched, standing
        );
        request.body = Some(id);
        request.class = Some(String::new()); // route costs, when there is a nav grid
        request.max_results = 64;
        let found = cover_candidates(world, &request).expect("a valid request");
        // One threat: exposure 0 is crouched, 1 standing; each posture has one point.
        let rank = |c: &CoverCandidate| {
            let leans = c.exposure[1].lean.iter().flatten().any(|&hidden| hidden == 0);
            (!leans, c.cost.unwrap_or(c.distance))
        };
        let best = found
            .iter()
            .filter(|c| c.exposure[0].hidden == 1)
            .min_by(|a, b| {
                let (a, b) = (rank(a), rank(b));
                a.0.cmp(&b.0).then(a.1.total_cmp(&b.1))
            });
        if let (Some(best), Some(hider)) = (best, world.component_mut::<Hider>(id)) {
            (hider.place, hider.along) = (best.spot.place, best.spot.along);
        }
    }
}
```

## Format

Metres and degrees. A value outside its range is `L4150`, at `/{field}` (`/cover/{field}` in a scene).

| field | default | what it sets, and why that value | valid |
|---|---|---|---|
| `layers` | `["default"]` | layers whose bodies **offer** places, by body layer or `QueryLayers`; **every** kinematic or rigid body on one counts once at rest, a standing character without an engine motor included, also with the default | not empty, no empty or repeated name |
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
| `lean_reach` | 0.8 | how far to the side a body brings its eyes and arms (`cover_candidates` moves the sight points this far out past the end; a sideways offset is kept); 0: no lean | 0 or above |
| `over_height` | 1.3 | the highest protection a standing body sees over; 0: none | 0 or above |
| `sight_height` | 1.6 | a standing body's sight point: it sees over only where the opening above the side holds this height | above 0, at most `height` |
| `vault_height` | 1.2 | the highest obstacle a body vaults; 0: no vault | 0 or above |
| `vault_depth` | 1.0 | the deepest obstacle it vaults; 0: no vault | 0 or above |
| `vault_drop` | 1.0 | how far below its start it may land; 0: no vault | 0 or above |
| `rest_speed` | 0.05 | the speed under which a moving body counts toward rest: a body creeping slower settles | above 0 |
| `rest_ticks` | 15 | the ticks a kinematic or rigid body rests before it gives cover: a quarter second | 1 to 65535 |

`Cover::set_config` replaces the config; the next `cover_update` rebuilds.

## Bodies that move

**A kinematic or rigid body on a named layer gives cover only after `rest_ticks` (15) ticks at rest, at the
start of a level too.** While it moves it neither gives, blocks nor protects; once it rests again it gives
places at its new pose. A tipped table gives the places of a tipped table.

- Who counts: a body that is not static, not a sensor, on a named layer the scene declares (body layer or
  `QueryLayers`), on an entity with **no engine motor**. A `CharacterMotor` or `ThrustMotor` body never counts.
  Neither does a body below one in the `Parent` hierarchy (a shield, a hurtbox, a held prop).
  **Every other body on a named layer counts, a standing character included**, also with the default
  `["default"]`: put characters and other bodies that should not count on a layer of their own.
- At rest: for `rest_ticks`, slower than `rest_speed` (0.05 m/s, at the fastest point, so turning counts) and
  within 1 cm of where the count started (at the defaults a steady creep needs under 0.04 m/s). A body the
  physics puts to sleep settles at once. A settled body that stays within 2 cm of where it settled keeps its
  places, whatever its speed; past that it starts again.
- Clocks: a held frame (`GameClock::hold`) and a hit-stop (`PhysicsWorld::freeze`) count no rest, but motion is
  still noticed. A hold still steps the physics, so a long one can put a body to sleep, which settles it. Under a slowed clock the speed and the count follow gameplay time, so a body rests after the
  same gameplay time as at full speed.
- The pose is read from the physics world as of the last completed step: a body pushed at tick N loses its
  places at tick N + 1.
- The rest state is a `CoverRest` component that `cover_update` writes: hashed and snapshotted, so a restored
  world has the places of the uninterrupted one. Do not author it.

## Rules

- **Motor bodies and sensors never count.** A motor body and a sensor neither give nor block cover.
  A character without an engine motor does count when it rests on a named layer.
- Statics off the named layers offer no place but still block and protect; so does a body on a named layer
  once it rests. A body that moves off the named layers neither gives nor blocks.
- The side of a triangle mesh faces the way its triangles wind: a one-sided fence gives cover on one side only,
  and an inside-out mesh loses its outer places.
- A place at least as wide as the body hides all of it. A narrower one leaves its edges out, by at most
  `radius - min(min_width / 2, radius)` on each side (0.15 m by default).
- A gap up to `join_gap` is closed, **and can still be seen through**; a wider one splits the place.
- A vault means a landing on the far side. Climbing onto an obstacle and standing there is not reported.
  No navigation link is made from a vault.
- A change is followed on the next tick: the places come from the physics of the last step.
- A change costs what is near it: the changed solid and its neighbours are worked again, with the runs joined
  to theirs and the moves beside them; `set_config` rebuilds everything. Indicative, measured on an unpinned
  machine: one prop moved among 500 takes under 0.5 ms. A long wall of tiles or in one piece is redone whole, and
  some cases are dearer, over that 0.5 ms: a crate along a 50 m wall that can be vaulted takes up to 1.5 ms, and a
  crate in a level made as one dense mesh up to 2.3 ms.
- Places are derived state: never hashed, never saved. Only `CoverRest` is.
- `L4151`: a name in `layers` is not a layer of the scene; the others still give places.
- `L4152` (warning): a layer is the source of no place though the scene has static bodies. Either none is on it,
  or none has a side at least `min_width` wide that reaches a level, with floor beside it. A layer with a
  movable body on it is not reported.
- `--trace` with the `cover` channel prints a line per update that changed a solid: the places, how many went
  and came, and per solid why (`added`, `removed`, `changed`, `settled`, `moving`, `layers`).

## Seeing it: the scene block and debug draw

A scene may carry a `cover:` block, read only by the built-in hosts (`ludion render`, `ludion check-scene`),
which show the statics only; a game's engine ignores it. Write only what differs from the defaults; `levels` replaces the list. It needs a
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
