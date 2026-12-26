---
description: Presentation entities and systems: drawn, never hashed, invisible to the sim; the L0028 rules
---

# Presentation state

**Scope:** juice that must not touch the simulation: score popups, a follow camera nothing
unprojects through, screen-shake bookkeeping. Defers to `ludion docs systems` (writing systems),
`ludion docs scene-format` (the file).

## The loop

1. Register the system after the sim ones: `Engine::builder().system("score", score).presentation_system("popups", popups)`.
   Presentation systems run last each tick, after physics.
2. In it, create entities with `world.spawn_presentation()`, author them in a scene with `presentation: true`, or send `entity.spawn` with `presentation: true`.
3. `ludion check-scene scene.yaml`, then step and compare `sim.hash`: it equals the same game without the presentation entities.

## Format

A presentation entity is an ordinary entity (any component, `Transform`, `Sprite`, `Name`) whose id
lies in a separate range (`ludion_ecs::PRESENTATION_BASE` and up; `is_presentation(id)`). It is drawn,
listed by `query.entities` and saved by `scene.save`, never hashed.

```yaml
entities:
  - name: ball                # sim entity: id 0
    components:
      Transform: {}
  - name: popup
    presentation: true        # after `name:`; omitted when false
    components:
      Transform: {}
```

`scene.save` writes sim entities first, then presentation ones. Entity references in a file name
document positions; `ludion_scene::instantiated_ids(&scene)` maps position to the spawned id, which
is not the position once the two kinds interleave. Sim ids never move: a scene with a popup spawns
its sim entities exactly as the scene without it.

## Rules

Crossing the boundary is `L0028`, in every direction:

| Who | Does | Result | Fix |
| --- | --- | --- | --- |
| sim system | `get`/`get_mut`/`insert`/`remove`/`despawn` on a presentation entity | `L0028` error, reported once | keep the data on a sim entity |
| sim system | `spawn_presentation` | panic `L0028` | spawn from a presentation system |
| presentation system | `get_mut`/`insert`/`remove`/`despawn` on a sim entity | `L0028` error, reported once | read it (`get`, read-only query) and write your own entity |
| presentation system | `spawn` | panic `L0028` | `spawn_presentation` |
| presentation system | `resource_mut`/`insert_resource` on a resource | panic `L0028` | only the outboxes `Diagnostics` and `AudioQueue` (and the prefab library, through `spawn_prefab`) are writable; `DebugDraw` panics |

- Every crossing is logged once per system/op/component even if the `Result` is discarded (`let _ = world.get_mut(..)`); `ludion_testkit::assert_no_boundary_crossings(engine.world())` fails a test on any.
- Randomness: `DeterministicRng::derived(seed, frame, entity)`, never the master `DeterministicRng`.
- **Stays sim:** a camera the sim unprojects through (the external game's grab, a twin-stick game's aim; a `CameraRig` camera is sim, `ludion docs camera`) and anything with a `Collider`. Making it presentation turns every sim read of it into `L0028`. The camera stays sim; the presentation half is a rendered-only `CameraOffset` on a presentation entity (`ludion docs camera`).
- A sim entity's entity-reference field (`Parent`, `Joint` ends) may not name a presentation entity: `L1036` in a scene and on the wire, `L1018` at `scene.save`. A presentation entity may name a sim one (a popup parented to the ball).
- Snapshot/replay: presentation state is snapshotted and restored, replayed, and never verified. Keyframe checks and `bisect` compare sim state only, so changing presentation code never invalidates a recording.

## Set dressing

Static visuals stay out of the hash: a prop's prefab marks its parts `presentation: true`, or you place any
prefab — an import included — with an instance entry's `presentation: true`; a prop that
needs a `Collider` keeps that part sim, **first**, and parents its visual parts to it. A map kit's
`presentation: true` does this for generated props (`ludion docs map-authoring`).

```yaml
# lamp.prefab.yaml
entities:
  - name: post                  # sim root: Collider, ids and hash as without the bulb
    components:
      Transform: {}
      Mesh:
        shape: cube
      Collider:
        shape:
          box:
            half_extents:
              - 0.5
              - 0.5
              - 0.5
  - name: bulb
    presentation: true
    components:
      Transform: {}
      Mesh:
        shape: cube
      Parent:
        index: 0
        generation: 0
```

- **Sim part first** (`L1036`): every part's hashed `PrefabInstance.root` names the first part, so a presentation first part with a sim one after it would hash a presentation id. All-presentation prefabs are fine.
- **`presentation: true` on an instance entry** spawns every part presentation, nested instances included (sticky; an inner entry cannot turn it back). A sim-only component (`Collider`, `Velocity`, joints, the character motor, `PathFollower`, `CameraRig`; a game marks its own with `Registry::mark_sim_only`) is `L1320`. For a sim `Collider` post with a visual body, keep the post sim and parent a presentation instance to it through `overrides`.
- **Spawn from the scene or `prefab.spawn`** (`presentation` param). `spawn_prefab(world, path, at, name, presentation)` works from either system kind: a presentation system spawns presentation parts (`true`, or an all-presentation prefab), a sim system sim parts; the other way round is `L0028`.
- **Ground is one `MeshGrid` entity** with `presentation: true`, not a tile entity per cell (`ludion docs mesh-grids`).
- **`Fade` on the root fades the children**: a mesh with no `Fade` of its own takes its nearest ancestor's.

## Hide versus fade

- **`Visibility { visible: false }` hides**: the entity and its `Parent` descendants leave every pass, shadows and lights included. A part's own `visible: true` never shows it under a hidden root. `cast_shadows: false` keeps it on screen without shadows.
- **`Fade` dithers** for camera occlusion: beauty pass only; shadows and point/spot lights ignore it, and a mesh without one takes its nearest ancestor's.
- A toggle on a presentation entity is presentation state: `sim.hash` does not move. Under present interpolation a hidden-to-shown entity snaps in like a spawn. `render.bounds` still reports a hidden entity, with `hidden: true`. A hidden emitter's playback is untouched.
- `examples/gallery/visibility.yaml` is the golden.

## Frame pacing

A window draws from a presenter thread at the display's refresh rate; the sim never waits on it. By default each tick's image is drawn once and repeated. `Engine::builder().present_interpolation(true)` instead draws every refresh blended between the last two ticks (the window lags up to one tick). Render-only: the sim, `WorldHash`, replays, screenshot, stream and goldens never blend.

`Engine::builder().low_latency(true)` keeps the window's `Fifo` swapchain but asks for frame latency 1 instead of 2: up to one refresh less input-to-photon, at the cost of less slack before a missed refresh. Not Mailbox or `FifoRelaxed`, which tear or drop frames. Window only; render-only like interpolation.

`LUDION_PRESENT_TRACE=1` also prints `input→present` p50/p95 and `frame latency`: the time from a mouse or keyboard event reaching the window to the first present of the frame that carries it returning. That is submission, not photon: frames the swapchain queues after `present` are invisible to it, and that queue (up to latency − 1 refreshes) is what `low_latency` shortens, so the figure moves little between off and on. Add the queue bound to read it; a photon capture is the true measure. Gamepad input is not stamped.

- **Blends:** the pose of meshes, sprites, lights, text, ground markers, drop-shadow anchors, decals, and the camera's pose, field of view and orthographic height (the rig's pose with a `CameraOffset` composed on, blended after the composition); particles (position, size, colour) and volley bullets (position), matched across ticks by a stable per-instance key. Births and deaths still appear at a tick. The camera blend lerps the two composed poses, so between ticks it is not exactly the rig's pose times the offset; the tick endpoints are exact.
- **World-anchored UI** (`UiWorldAnchor`) follows the blended camera and target point; other UI takes the newer tick (below). Under `late_latch` an anchor follows the blended, not the latched, camera.
- **Takes the newer tick:** fade, visibility, materials, other UI, animation (clips and skinned poses stay stepped). Billboards (sprites, particles, text) face the newer tick's camera while the camera itself blends.
- **Snaps:** a spawn, `teleport_character`, `snap_rig`, a rig written with `blend_in.seconds: 0` (`ludion docs camera`), a sequence `transform` key with `over: 0`, a scene load, switch or restore, a re-based or skipped tick, and a change of aspect (the camera only). `NoInterpolate` on the `CameraOffset` entity cuts the camera for that tick. Motion blur cuts with these (`ludion docs motion-blur`).
- **A hand-written teleport** (writing `Transform` far from last tick) slides unless you `world.insert(id, NoInterpolate)` in the tick that writes it. Children follow; the marker lasts one tick and is never hashed.

## Late latch

`Engine::builder().late_latch(true)` re-resolves the first-person or chase camera every refresh with the mouse motion the last tick has not consumed yet, so look reaches the screen at display rate instead of after the next tick. Opt-in, window only, render-only: the sim, `WorldHash`, scenes, replays, screenshot, stream and goldens never see it.

- **Scope:** a single unparented perspective `first_person` or `chase` `CameraRig` camera, and only while the window's pointer is locked (`CursorMode::Locked`); a menu over the rig never wobbles. Mouse only: the gamepad stick is not latched.
- **No pop:** the view is `resolved_camera` with the pending counts turned into look through `look_deg_per_count`, exactly what `add_look_counts` gives the sim, so the tick that consumes them draws the same camera. The contract: while the pointer is locked, every motion must reach `add_look_counts`. A game that ignores look while locked (a cutscene, hit-stun) shows a latched pop until it releases the lock.
- **Blend:** the camera's rotation is not interpolated; with `present_interpolation` on the blended position is kept and only the rotation is substituted.
- **Cost:** a latched refresh is a full re-render, one per refresh while new motion arrives (same class as `present_interpolation`); with no new motion the last image is re-presented. Billboards and particles face the tick's camera, so a fast flick shows them up to one tick behind.
- **Trace:** `LUDION_PRESENT_TRACE=1` appends `latched presents` and `latched look→present` p50/p95: the oldest look count since the last render to that frame's present returning (submission, like `input→present`).

## Gotchas

- An entity-count assertion over `world.entities()` excludes presentation entities; use `presentation_entities()` for those.
- `ludion explain L0028` / `L1036` carry the full text.

## Next

- `ludion docs systems` — writing systems and the determinism rules.
- `ludion docs scene-format` — the scene file the key lives in.
- `ludion docs components-fx` — particles, the other presentation-shaped effect.
- `ludion docs culling` — the GPU frustum cull each render runs against its own camera.
- `ludion docs world-tweens` — closed-form motion a presentation system scrubs.
