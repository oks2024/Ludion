---
description: Tween tracks on world entities and the Playhead clock, also for particles and clips
---

# World tweens

**Scope:** moving, turning, scaling, tinting, flashing and glowing a world entity without writing per-tick state, on a clock the game may scrub; `ParticleEmitter` and `Animation` run on the same clocks. Screen-space elements are `ludion docs ui-tweens`; flipbook frames are `ludion docs sprite-animation`.

## The loop

Add `Tween` to the entity (and a `Playhead` entity when the game drives the clock), `ludion check-scene`, `ludion render`. `extract` samples every track when it draws. A `presentation_system` moves the playhead.

```yaml
format: 1
entities:
  - name: clock
    presentation: true
    components:
      Playhead:
        at: 0.0
  - name: hero
    presentation: true
    components:
      Transform: {}
      Sprite:
        size:
          - 1.0
          - 1.0
      Tween:
        clock:
          playhead:
            index: 0
            generation: 0
        tracks:
          - field: translation
            from:
              - 0.0
              - 0.0
              - 0.0
            to:
              - 1.0
              - 0.0
              - 0.0
            duration: 0.5
            ease: out_quad
          - field: flash
            from:
              - 1.0
            to:
              - 0.0
            start: 60
            duration: 0.25
```

`index` is the playhead's position in the file's `entities` list (`ludion docs hierarchy`).

A burst beside that hero, on the same playhead:

```yaml
  - name: sparks
    presentation: true
    components:
      Transform: {}
      ParticleEmitter:
        rate: 0.0
        burst: 40
        started: 60
        clock:
          playhead:
            index: 0
            generation: 0
```

## Format

| Track field | Default | Notes |
|---|---|---|
| `field` | required | `translation` (3), `rotation` (3, Euler XYZ degrees), `scale` (3), `color` (4, linear RGBA), `flash` (1), `emissive` (1, `>= 0`: `L1640`) |
| `from`, `to` | required | exactly the field's arity, finite (`L1640`) |
| `start` | `0` | whole ticks on the tween's clock |
| `duration` | `1` | seconds, `>= 0` (`L1640`); `0` is `to` from `start` on |
| `ease` | `linear` | `linear smooth step in_quad out_quad in_out_quad in_cubic out_cubic in_out_cubic out_back` |
| `repeat` | `once` | `once` holds `to`; `loop` restarts; `ping_pong` mirrors on odd periods |

| Component field | Default | Notes |
|---|---|---|
| `Tween.clock` | `real` | `real` is the sim tick; `game` the gameplay instant, fractions of a tick included, still during a `GameClock` hold; `{ playhead: { index, generation } }` the `at` of that entity's `Playhead` |
| `Tween.tracks` | none | every track runs on the one clock |
| `Playhead.at` | `0` | position in ticks, `f64`, any sign, fractions meaningful, finite (`L1641`) |

Every field **replaces** the stored value it names: `translation`, `rotation` and `scale` stand in for the `Transform`'s (local to a `Parent`); `color` and `flash` for the `Sprite`'s, else for the entity's own `Mesh`'s (a `Sprite` wins when both are present); `emissive` for `Mesh.emissive`.

## Rules

- **Several tracks on one field** order by `start`. Before the first `start` the value is that track's `from`. Otherwise the track with the latest `start` not after the position plays, so a finished track holds its end value until the next one starts, and a later `start` cuts off a track that overlaps it. Two tracks on one field with one `start` are `L1640`.
- A track is exactly `to` at its end under every ease; `out_back` passes beyond `to` before it settles there.
- **`L1640` is a check on documents:** it fires when a scene or wire payload is validated. A `Tween` built in Rust is not validated: a missing `from`/`to` number reads as `0`, extra numbers are ignored, and of two tracks on one field with one `start` the later list entry plays from that `start` on (before the field's first `start`, the earlier entry's `from` holds).
- **Effects follow the playhead too.** `ParticleEmitter` (`ludion docs particles`) and `Animation` (`ludion docs sprite-animation`, `ludion docs voxel-animation`) take the same `clock`, but default to `game`, not `real`. Their `started` is a tick on that clock. A clip off `game` is visual-only.
- The value is a function of the position alone: playing forward, jumping and rewinding to a position draw the same bits.
- Nothing is written to the world. A presentation entity is the home for the tween and its playhead (`ludion docs presentation`), and there the world hash never moves. A sim entity's tween can change what a sim cursor's hashed `UiPointerState` picks, deterministically: that pick poses sim entities' tweens on `real`, `game` or sim-entity playheads, and skips a tween whose playhead is a presentation entity (scene load refuses that pairing, `L1036`).
- Children of a tweened entity follow it, as do its lights, decals and particles.
- A playhead that is dead, has no `Playhead` or holds a non-finite `at` leaves the whole tween off: the stored values are drawn, with the degraded warning `L2310`.
- Skipped with `L2311`: a `color` or `flash` track on an entity with neither `Sprite` nor `Mesh`, an `emissive` track without a `Mesh`, and an `emissive` track on a mesh that authors its own material.
- On a mesh, `color` multiplies the palette or vertex colour, so it tints voxel models and assemblies too; an assembly's parts all take the entity's values. `emissive` has no effect on a mesh that authors its own material. A voxel palette or mesh document does by setting `roughness`, `metallic`, `emissive` or `porosity`: drop those fields (or put the glow in the palette). A sculpt always does. Either way, `flash` toward an HDR `flash_color` drives a glow.
- **Tempo** is `Playhead::advance(rate, ticks)`, which adds `rate * ticks`; a per-tick system passes its tempo and `1.0`. `1.0` is real time, `4.0` fast-forward, `0.0` pause, `-1.0` rewind. `advance` accumulates in `f64`, so a tempo with no exact binary form (`1.1`) lands next to a beat, not on it: for a step, a stop at a beat or a rewind to one, write `at` directly (`at = beat_start as f64`).
- Game logic and tests sample the same function: `ludion::math::tween_sample(&tween, field, at, tick_rate)`.
- A copyable transport (play, fast-forward, pause, step, rewind, with a burst and a clip along) is the engine's `world_tween_playback` example: `cargo run -p ludion --example world_tween_playback`.

## Gotchas

- Move a playhead from a presentation system, on a presentation entity: such a system cannot write a resource (`L0028`).
- A playhead must live as long as what names it: a dead reference refuses the save (`L1018`), and a scene switch without the playhead drops the whole component (`L3043`).
- A `Camera` or the sun on, or parented under, a tweened entity ignores the tween and uses the stored pose.
- A clip-posed prefab part ignores its tween's transform tracks.
- A `Static` entity's kept meshes do not follow a tween.
- `MeshGrid` legend cells and GI injection use the stored values.
- Under display-paced present a tweened pose updates once per tick, not per displayed frame.
- `start` is ticks but `duration` is seconds: at 60 Hz a track that follows a one-second track starts at `60`.

## Next

- `examples/gallery/staged/world-tweens-mesh.yaml` in the engine checkout — the mesh tracks on a playhead: primitives, a voxel model and an assembly.
- `examples/gallery/staged/effects-on-a-playhead.yaml` there — a burst, a plume, a flipbook and an assembly clip on one playhead.
- `ludion docs ui-tweens` — the screen-space twin.
- `ludion docs game-clock` — what holds the `game` clock.
- `ludion docs sequences` — authored beats on a timeline; a tween on a playhead is for a log the game builds at runtime and scrubs.
- `ludion docs presentation` — presentation entities and systems.
