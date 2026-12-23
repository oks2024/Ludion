# Plan: Space sky

> Status: **both waves shipped** (an external game's request): `Environment.stars` and `Environment.nebula`, the
> `SkyBody` component, `ludion docs sky-bodies`, the `sky_bodies` example and the `star-field` and `sky-bodies`
> gallery scenes. Owed: the owner's look and the macOS goldens of both scenes.

## Why

An external game asks for a sky seen from space or at night: stars, soft coloured clouds of gas, and suns, moons and
planets, some of which grow as the player travels toward them. The sky is procedural by decision, never an image asset.

## Decisions

1. **Stars and nebula are `Environment` fields; bodies are a component.** One field of each layer per sky. Bodies are
   several per scene and a game moves them each tick, so each is a `SkyBody` on an entity.
2. **Generic names.** A body is a disc with a direction and a size, not a moon or a planet.
3. **Visual only.** Stars, nebula and bodies light nothing and never enter the image-based lighting or a reflection
   probe. An eclipse does not dim the scene's light.
4. **One follower.** A `follows_light` body sits on the `DirectionalLight` and replaces the authored sun disc. It draws
   first, so a smaller or larger moon can cross it.
5. **Larger over smaller** among the other bodies.
6. **Colours are resolved on the CPU**, so every sky draw takes the same lanes.
7. **One far field.** Stars, nebula and bodies compose once, and the atmosphere multiplies the whole of it once. The
   computed gradient that replaces the atmosphere takes the air at a body's centre.
8. **Out:** rings, textures, and parallax done by the engine: a game writes a body's direction and size from its own
   positions.

## Waves

- **Stars and nebula** — the two procedural layers, their fields, the `star-field` gallery scene.
- **Sky bodies** — the component, the draw in every sky, `ludion docs sky-bodies`, the example and the `sky-bodies`
  gallery scene.

## Status

- **Stars and nebula shipped.**
- **Sky bodies shipped.** GPU tests are in `crates/ludion-renderer/src/render/tests/sky_bodies.rs`; the example has a
  twin-run hash test.
- **Cost, RTX 3090, 1920x1080.** Bodies (`needs_gpu_bench_sky_bodies`, rimmed, half of them lit): 8 of 2 degrees
  0.07 ms; 8 overlapping of 60 degrees 0.11 ms, or 0.14 ms over stars and nebula. Stars and nebula add to the sky
  pass, by `ludion profile` on sky-only scenes: 0.69 ms with the `star-field` settings (density 0.6, coverage 0.4,
  nebula scale 50) and 0.74 ms at density 1, coverage 0.6, scale 30.
- **Owed:** the owner's look at both scenes and the macOS goldens `star-field` and `sky-bodies`.
