# Cover places — where a body can stand behind the geometry

## Status

**Mechanized; owner look and pinned-machine runs owed.** An external game asked for places beside static and resting colliders where a body stands protected, with the moves each offers, queries over them and holds. Built:

- **Places from posed geometry** (Lore 2736): `ludion-cover`, `Cover`, `CoverConfig`, levels, openings, lean, step out, over, vault, the `cover:` scene block, `--debug-draw cover`, codes L4150–L4152.
- **Bodies that move** (Lore 2739): a kinematic or rigid body gives places after it rests, `CoverRest`.
- **Queries** (Lore 2740): `cover_candidates` and `cover_neighbours`, perception's sight test, route cost.
- **Parallel queries**: many agents ask in one tick over `par`.
- **Holds**: `CoverHolder`, conflicts, the anchor that follows its place, loss reasons, `CoverEvents`, L4154.
- **Close**: `cargo run -p ludion --example cover_places`, the docs examples run by `cover_smoke`, the hold bench, `ludion docs cover-places`.

## Decisions

- **The place list is a pure function of the posed solids and the config.** An incremental rebuild equals a full one bit for bit; snapshot, restore and identity follow.
- **Ids come from the place's own geometry**, never a counter, so an unrelated rebuild keeps every id.
- **No physics queries for derivation.** A body creeping below the rest threshold would make an old place differ from a restored one; probes read the pose at which the body came to rest.
- **Rest before cover.** A moving body gives, blocks and protects nothing.
- **Facts, never a score.** Choosing where to stand is the game's.
- **Protection is perception's own ray test**, so a door that closes counts.
- **A hold stores an anchor (point and facing), not an id.** It follows its place only within a bounded total drift.
- **Earliest claim wins, then the lower entity.**
- **Loss reasons are read from the world, never from the last change**, so a restore cannot change them.
- **No retry after a refusal or a loss**: the game writes another claim.
- **No `NavLink` from a vault**; a vault reports its landing point.
- **A stretch under a window is its own low place**, with `over` and the opening's extent.

## Cut

Scoring, tactics, animation, attaching a body, places on moving objects, one config per body size, several floors inside one solid's slice beyond those the probes find, a claim queue, debug draw of holds.

## What would reopen it

- **One config per body size**, when a game has bodies of two sizes that take cover.
- **Cover on moving vehicles**, when a game needs places that ride a body.
- **Derived `NavLink`s**, when a game's agents must route over a vault.
- **A claim queue**, when agents must wait for a held spot and not choose another.
