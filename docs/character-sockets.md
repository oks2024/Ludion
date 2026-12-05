---
description: Character sockets: ParentJoint makes a prop follow a joint of a skinned Parent
---

# Character sockets

**Scope:** attaching an entity to a joint of a skinned mesh with `ParentJoint`. The skinned assembly
document, clips and `crossfade` are owned by `ludion docs character-animation`; `hold` and events by
`ludion docs animation-events`.

## Sockets

`ParentJoint` makes a prop follow a joint of a skinned mesh. The parent is the skin
(`shape: assembly` with a skinned body, or `asset` with `joints:`); the child's `Transform` is local to the joint's model transform.

```yaml
- name: baton
  components:
    Parent: { index: 3, generation: 0 }   # the mannequin entity
    ParentJoint: { joint: lower_arm_l }
    Transform: { translation: [0.0, 0.2, 0.0] }   # along the bone, to the hand
    Mesh: { shape: cube, color: [1.0, 0.15, 0.55, 1.0] }
```

- **Rest vs drawn.** Sim reads (`world_transform`, `world_affine`, physics, `reparent`) compose the joint's
  **rest** pose, so no `WorldHash` depends on clip data. The draw composes the **posed** joint — the clip,
  the crossfade, the held tick of `hold` and any `SkinBone` followers — and the child's descendants ride on it.
  The sim reads the rest pose from the skin's committed mesh document under the project root; without it
  (an engine with no root, or a missing mesh) the child composes as a plain `Parent`, so its sim results
  and hashes differ. One exception: a `MeleeSwing` with `pose: socket:` reads the joint's **clip** pose in
  the sim (`hold` and `SkinBone` followers ignored), which makes that clip's timing sim input
  (`ludion docs melee-hit-shapes`).
- A voxel assembly is a socket parent too, `joint` naming a part (frame = its pivot; sim reads use its rest
  frame, the draw its animated pose): `ludion docs voxel-assemblies` §Sockets on parts.
- Under present interpolation the socket child and its subtree take the skin's blend key, so the prop
  never swims against the body.
- `posed_joint_world(world, skin, joint, now) -> Result<Option<WorldPose>, Diagnostic>` is presentation
  and host only; a sim system gets `L0028`. `Ok(None)` means a dead skin, no `Transform`, not a skin, or an
  unknown joint; a skin without `Animation` returns the rest pose. Idiom: on the hit tick a presentation
  system spawns the thrown prop at that pose with `spawn_presentation`.
- `L1318` (no `Parent`, or the parent is not a skinned mesh) and `L1319` (unknown joint; the help names the
  nearest) fire at load, `check-scene` and prefab spawn. A runtime miss composes as a plain `Parent`, silently.
- Author a uniform skin scale: `WorldPose` is TRS, so a sheared pose is lossy. `reparent(.., Keep::World)`
  on a socket child keeps the rest-pose world, not the drawn one.
- Example (three phases of `run`, a prop on each `lower_arm_l`):
  `ludion render --scene examples/gallery/character-socket.yaml --frames 60`.

## Next

- `ludion docs character-animation` — the skinned assembly document, clips, crossfade and crowd posing.
- `ludion docs animation-events` — `AnimationEvents` and stepped playback.
- `ludion docs hierarchy` — `Parent` and `ParentJoint` rules.
- `ludion docs voxel-assemblies` — sockets on a voxel assembly's parts.
- `ludion docs melee-hit-shapes` — melee sweeps along a hand-authored arc or a joint's clip pose (`socket`).
- `ludion docs weapon-trails` — `Trail`, the fading ribbon between a tip and a base socket.
