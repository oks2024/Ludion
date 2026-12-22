---
description: ParticleEmitter texture, flipbook and soft — sheet particles, frame rules, sheet layout, limits
---

# Particle textures: `texture`, `flipbook`, `soft`

**Scope:** the three drawn-only `ParticleEmitter` fields that put a PNG on each particle, play it as
a flipbook sheet, and fade particles softly into geometry. The emitter itself (rate, life, colour,
firing a burst) is `ludion docs particles`; slowing and holding time is `ludion docs game-clock`.

## The loop

1. **Author a sheet** (layout below) under the content root and name it in `texture`.
2. **Add `flipbook`** if the sheet holds frames, and `soft` if the particles touch the ground.
3. **Check and look:** `ludion check-scene <scene>`, then `ludion render --scene <scene> --frames N`.
4. **Runnable example:** `cargo run -p ludion --example textured_particles` — looping torch smoke
   and soft ground dust playing once per life, printing each emitter's frames; its test
   (`crates/ludion/tests/textured_particles.rs`) proves rerun identity and a held clock holding.
5. **Gallery look:** `examples/gallery/particles-textured/` — the scene and the two sheets it reads.

## Format

```yaml
ParticleEmitter:
  texture: sheets/smoke.png          # PNG relative to the content root (default none = the analytic disc; missing file L1101 at /texture)
  flipbook:                          # read the texture as frames (default none; needs texture: L2118)
    columns: 4                       # frames across, 1..=64 (L1014)
    rows: 4                          # frames down, 1..=64 (L1014)
    fps: 12.0                        # frames/second: required with loop, finite > 0 (L2116); ignored with life
    mode: loop                       # loop | life (default loop)
  soft: 0.5                          # fade distance in metres near opaque geometry (default none = off; finite > 0: L2117)
```

The fields join the rest of `ParticleEmitter` (`ludion docs particles`); an emitter without them
draws exactly as before.

## Rules

- **The frame is chosen at draw time from the particle's age on the emitter's clock, never stored.**
  `loop`: frame = floor(age × fps) mod (columns × rows), from each particle's release. `life`: the
  sheet plays once across each particle's own life — first frame at release, last before death;
  `fps` is ignored. Slow motion and a held `GameClock` follow with no code on `clock: game` (the
  default), and only there; nothing is stepped, saved or hashed, so `WorldHash` and replays do not move.
- **Sheet layout.** Equal cells, row-major from the top-left, **no gutter**: frame 0 is the top-left
  cell, frame `columns` starts the second row. Any PNG size works as long as it divides into the
  grid. Keep each frame's content at least 1 px inside its cell — linear filtering samples half a
  texel in, and an edge-touching frame shows a seam.
- **Straight alpha; the texel alpha is coverage.** RGB multiplies the particle's colour
  (`start_color` → `end_color`), so author sheets white and tint in the emitter. An opaque-alpha
  PNG draws a solid square. `softness` is ignored on a textured particle — the sheet's alpha is the
  edge.
- **`soft` is metres of view depth, unscaled by `Transform.scale`.** A particle fades where it comes
  within `soft` of opaque depth, so dust reads as settling into the floor instead of cutting it.
- **One sheet per emitter; no shared atlas** (`Plan/particles-engine-and-editor.md` decision 13):
  two looks are two emitters, each with its own PNG. A sheet loads through the sprite texture
  policy, like a `Sprite`'s loose PNG.

## Gotchas

- An atlas produced by `ludion generate-atlas` pads every region with a gutter, so it is not a
  uniform cell grid — a flipbook over it drifts. Author the sheet as a plain grid PNG.
- `ludion texture` writes opaque alpha; its output is a grey square on a particle.
- Viewmodel particles never soft-fade (the viewmodel draws in its own depth slice).
- Particles cast no shadows, textured or not.
- Textured and soft are pipeline variants of the one particle shader: a plain emitter keeps the
  plain variant and costs what it did; soft adds a scene-depth copy only on frames where a world
  particle is soft.

## Next

- `ludion docs particles` — the emitter: spawning, motion, colour, bursts.
- `ludion docs game-clock` — `GameClock`, slow motion and holding time.
- `ludion docs sprites` — the sprite texture policy a sheet loads through.
