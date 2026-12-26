---
description: ParticleEmitter space world and inherit_velocity — particles that stay where released
---

# World-space particles: `space: world`

**Scope:** the two `ParticleEmitter` fields that leave particles behind a moving emitter. The emitter
itself (shapes, rate, life, colour, bursts) is `ludion docs particles`.

```yaml
ParticleEmitter:
  space: world                       # local (default) | world
  inherit_velocity: 0.0              # share of the emitter's own velocity a particle starts with, [0,1] (L1014)
```

With `space: world` a particle keeps the place, direction and settings it was released with while the
emitter moves, turns or changes. The default `local` carries the whole plume with the entity, and
`inherit_velocity` does nothing there.

## Looking at it

`ludion render --frames N` shows a world plume from the first ticks on; tick 0 is empty.
`cargo run -p ludion --example world_emitter` is the runnable pattern.

## Rules

- **It starts empty** at load, restore and spawn. The first tick only records where the emitter is.
  There is no steady state at frame 0. A burst with `started: 0` still fires at load.
- **Write the fields live.** `rate`, sizes, colours, `life`, `speed`, `gravity` and the rest are
  captured at release: a write reaches only later particles. `texture` and `flipbook` are read live,
  so changing them changes every living particle.
- **To stop, write `rate: 0`.** Despawning the entity, removing the component or setting
  `space: local` drops its particles at once. To let them finish, write `rate: 0` and despawn after
  `life[1]`.
- **A hidden emitter** (`Visibility`) draws nothing and keeps recording.
- **Time:** `clock: game` releases nothing under a held clock and fewer per tick under a slowed one,
  at the same spacing along the path. A move during a hold leaves no line. `clock: real` keeps
  releasing and ageing. Changing `clock`, or a clock that runs backward, restarts empty.
- **No playhead:** `clock: { playhead: .. }` with `space: world` is `L2119`, because the history only
  runs forward.
- **A cut leaves no line.** A jump marked `NoInterpolate` releases nothing across it, and earlier
  particles stay. A teleport by the host while the sim is paused is not seen as a cut. An open
  looping `PathFollower`'s wrap is cut too; any other jump of a followed or hand-moved entity needs
  `NoInterpolate`.
- **Under a `Viewmodel`** the emitter's particles are drawn by the world camera, not the lens.
- **The cap** is 4096 living particles per emitter; past it the newest released win.
- **`--quality low`** draws an even quarter of the released particles.
- **Not sim state:** never hashed, recorded or snapshotted, and nothing can query a particle's place.
- **Display-paced present:** a tick's new particles appear together, up to a tick ahead of the drawn
  emitter.

## Cost

On an unpinned Apple M5, 8 moving emitters with 4,000 living lit, soft particles at 1080p: CPU
extraction took 0.54 ms (0.51 to 0.60 over 7 runs) against 0.44 ms (0.42 to 0.52) for the same
emitters with `space: local`. The GPU `scene` pass showed no difference above the noise between runs.

## Next

- `ludion docs particles` — the emitter's fields and the `local` rules.
- `ludion docs weapon-trails` — `Trail`, a continuous ribbon behind a moving point.
