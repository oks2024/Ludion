---
description: Skinned assemblies: kind: assembly with mesh, clips, crossfade, crowd posing cost
---

# Character animation

**Scope:** making a skinned mesh move under game code — the skinned `kind: assembly` document, the clips
`ludion import` produces from Blender, and `crossfade`. `AnimationEvents` and stepped playback are owned
by `ludion docs animation-events`; `ParentJoint` sockets by `ludion docs character-sockets`. The
`Animation` component's fields and defaults are owned by `ludion docs components`; the clip strips and
their flags by `ludion docs voxel-animation`; the rig itself by `ludion docs blender-craft`.

## The skinned assembly document

A `kind: assembly` document with `mesh:` (instead of voxel `parts:`) binds a skinned mesh to named clips.
An entity draws it with `Mesh.shape: { assembly: "characters/hero.assembly.yaml" }`, the spelling that
draws a voxel one too (`mesh:` decides the body), and `Animation.clip` names a key of its `clips:`.
`kind: character` was merged into `kind: assembly`: a document still saying it is `L1246` — change the
`kind:` line. `Mesh.shape: { character: … }` is `L1246` too: write `assembly:` for `character:`. Example:
`examples/gallery/characters/mannequin.assembly.yaml`; run
`cargo run -p ludion-engine --example character_clips` to print each clip's effective values.

```yaml
format: 1
kind: assembly
mesh: ../meshes/skin-mannequin.mesh.yaml
clips:
  idle: ../clips/idle.anim.yaml
  run:
    clip: ../clips/run.anim.yaml
    speed: 1.2
    events:
      - t: 0.1
        name: foot_l
```

- A clip entry is the scalar path, canonical unless it carries an overlay (`speed`, `events`).
- `mesh` and each `clip` resolve relative to the assembly file; `..` is legal, an absolute, drive or device path is refused (`L1138`). A plain
  `{ asset: … }` of the same mesh shares one GPU upload.
- `events` overlays a clip that has none of its own (an imported clip never does); overlay events
  on a clip that has its own are `L1138`, as are a mesh with no `joints:` and a clip track naming
  a joint the mesh lacks. An overlay event past the clip's duration, or at it on a looping clip (a loop's end is its
  start), is `L1198`; a malformed
  document is `L1137`.
- **Playback.** An entity with `Animation.clip` naming a bound clip poses the skin from it: a track
  binds to the joint of the same name, a joint with no track stays at rest, and a channel a track
  leaves out keeps its bind value. Rotation slerps, so
  a segment turning 180° or more on an axis, or past half a circle combined, is
  `L1142`: split it. `scale` composes down the joint chain, and the binding's `speed` multiplies
  `Animation.speed`. An empty or unbound clip name draws the rest pose. The pose is never hashed or recorded, and sim code cannot read it; presentation code reads it through `posed_joint_world` (`ludion docs character-sockets`). A skin with `SkinBone`
  followers is posed by them instead. A running skin can leave its clip for a ragdoll with `switch_skin_to_ragdoll`, which drops `Animation` and poses from rest (`ludion docs physics-joints`). Lighting follows the pose: a non-uniform joint scale
  bends the skin's normals with the surface.
- Editing the assembly document, its mesh or any clip re-reads it (the pose; `AnimationEvents` picks up retimed events at the next load, restore or scene switch). `ludion check-scene <file>` loads and
  reports it, with a `contact <joint>: height min … max …` line per clip for each ground-contact
  joint (a leaf joint at the mesh's floor at rest — the feet), sampled at 30 Hz in
  mesh units; `SkinBone` parts can name a skinned assembly's skin.

## Clips

- A clip is a committed `kind: animation` file under `clips/`, imported from a glTF by
  `ludion import <glb>` (one clip per glTF animation, one track per joint, bound by joint name).
  `loop` and the key-reduction tolerances come from the Blender Action's custom properties (glTF
  animation `extras`), never from CLI flags.
- **Edit the bpy source, never the clip.** A clip carries `generated_from:`; a drift gate re-imports
  it and fails on a byte difference. The mannequin's source is
  `crates/ludion-import/tests/fixtures/skin-mannequin-clips.py` and its re-import recipe is the doc
  comment of `crates/ludion-cli/tests/import.rs`'s clip drift test.
- **A pelvis scale rescales every joint under it.** A squash on the root lifts or sinks the feet by
  `leg_length × (scale − 1)`; a `min` below zero in `check-scene <x>.assembly.yaml`'s `contact` lines is a foot through the
  floor. The mannequin's `jump` keeps `drop = 0.52 × (sy − 1) + air` for exactly this.
- **Root motion.** A track named `$root` targets no joint: `root_motion_delta` reads it, in mesh units, on the
  binding's `speed` (`ludion docs voxel-animation` §Root motion).

## Layers

A skinned assembly may declare `masks:` (named joint sets), and an entity may carry `AnimationLayers` to play
masked override or additive clips over its base `Animation`; `ludion docs animation-layers`.

## Crossfade

- Call `crossfade(&mut animation, clip, seconds, ctx.game_frame)` instead of writing `clip`: the
  old clip becomes `from`, `started` restamps, and the pose blends until `seconds` have passed.
- `seconds <= 0` is a **hard cut** and clears `from`. Interrupting a fade in progress drops the older
  outgoing clip, which pops.
- `from` **persists after the fade ends**, so a stateless driver can read where a clip was entered
  from (the cycle below picks the next clip after `run` from it).
- To change speed mid-clip call `set_clip_speed(&mut animation, speed, ctx.game_time)`: clip time stays
  continuous for the pose and for events. It moves the incoming side only; a fading-out clip keeps the
  rate it had. Write `speed` directly only together with a new `started`. Under `GameClock::scale` a speed change applies on the floor gameplay frame, so the pose jumps by the
  fraction times the speed difference (`ludion docs game-clock`).
- To pick clips from a table of states and edges instead of a hand-written system, use an `AnimGraph`:
  `ludion docs animation-layers` §State graph.
- A sprite flipbook cannot crossfade: `L1209`.

## Crowd posing

- **Parallel, deterministic.** Extract's `Skin` phase samples palettes in fixed chunks through
  `ludion_core::par`, joined in order: byte-identical at any thread count. `hold` does not save sampling: a rest skin samples no joints; a `SkinBone`-followed skin is posed from its parts every extract and counts in `palettes_sampled`/`joints_sampled`; every other skinned instance is sampled every extract.
- **Reading a profile.** `ludion profile` and a game's `--profile N` (`ludion docs running`) report
  `ProfileReport.skin`, offline only: `pose_median_ms` (the `Skin` phase) and `<count>_median` for `instances`,
  `palettes_sampled`, `palettes_reused`, `palettes_shared` (both reserved, always 0) and `joints_sampled`.
  Per extract `instances = sampled + reused + shared`. Read the time beside `sim.threads`.
  `ProfileReport.extract.phases` times every extract phase: `poses` scales with `ParentJoint` sockets on
  animated skins (each such skin is posed once, here), `place` with entities, `meshes` with drawn instances, `skin`
  with skinned instances and joints.
- **Indicative figures** (RTX 3090 / 5950X, release): 500 figures, 5,500 joints: 0.37 ms at 1 thread, 0.32 ms at 8 or 32. The owner is `Plan/animation-clips.md` Status "Crowd posing".
- **Sockets pose once.** A skin carrying a `ParentJoint` child is posed in the parallel `Poses` phase and `Skin` reuses that palette, so a socket costs no second pose. 500 socketed figures, `Poses`+`Skin` (RTX 3090 / 5950X, release): 1.05 ms to 0.70 at 1 thread, 1.03 to 0.75 at 8.
- Bench: `cargo test -p ludion-engine --release --test it -- skin_pose --ignored --nocapture` (`socket_pose` for the socketed crowd).

## Strips

`ludion render --model <x>.assembly.yaml --clip <name>` (or `--crossfade`) renders a strip without
a game; flags: `ludion docs voxel-animation`.

## Worked example

`examples/gallery/character-cycle.yaml` is one mannequin; `crates/ludion-testkit/tests/common/mod.rs`
is its whole game half: a transition table of `(clip, entered from, leaves on, next, fade)` driving
idle → run → jump → run → spin → run → idle, one-shots leaving on `end`, the spin a hard cut. Its
proofs: `crates/ludion-testkit/tests/character_cycle.rs` (switch log, trace, replay) and the
`character-cycle-driven` golden in `gallery.rs`.

The same driver is a runnable host, `crates/ludion-testkit/examples/character_cycle.rs`; add `--window` to watch it or `--replay-verify examples/gallery/character-cycle.lrp` to verify the recording:

```text
cargo run -p ludion-testkit --example character_cycle -- --scene examples/gallery/character-cycle.yaml --window
```

## Next

- `ludion docs animation-events` — `AnimationEvents` and stepped playback.
- `ludion docs character-sockets` — `ParentJoint` on a skinned `Parent`.
- `ludion docs animation-layers` — bone masks and masked override/additive layers over the base clip.
- `ludion docs skinned-ik` — two-bone `ik:` chains (feet, hands) solved over the clip.
- `ludion docs hierarchy` — `Parent` and `ParentJoint` rules.
- `ludion docs voxel-animation` — clip strips and rigid assemblies.
- `ludion docs components` — the `Animation` component's fields and defaults.
- `ludion docs sprite-animation` — `Animation` over a `Sprite` flipbook.
- `ludion docs blender-craft` — authoring the rig and clips in Blender.
- `ludion docs prefab-animation` — rigid node clips on a prefab, no skin.
