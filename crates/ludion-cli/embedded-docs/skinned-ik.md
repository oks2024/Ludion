---
description: two-bone ik chains on a skinned assembly (feet, hands), driven by IkTargets
---

# Skinned IK

**Scope:** `ik:` chains on a skinned `kind: assembly` (`mesh:` set) — planting feet on uneven ground,
reaching a hand. Targets, weights and fades are `IkTargets`' (`ludion docs voxel-animation` §IK); the
clip under it is `ludion docs character-animation`.

## The loop

1. Add a `chain` per limb to the assembly's `ik:`; `ludion check-scene <assembly>` validates it.
2. Each tick the game writes an `IkTargets` point per limb from its own ground query.
3. Read the solved joints with `posed_joint_world` from the host or a presentation system.

`cargo run -p ludion --example skinned_foot_ik` stands the gallery's feet mannequin
(`characters/mannequin-feet.assembly.yaml`) on a 15° slope, both feet within 1e-3 m of their targets.
The gallery scene `skinned-ik-slope.yaml` plants the same way on a 30° ramp, with scene `IkTargets`,
beside an untargeted twin whose downhill foot floats.

## Format

```yaml
ik:
  leg_l:
    chain:
      - upper_leg_l
      - lower_leg_l
      - foot_l
    hinge:
      axis:
        - 1.0
        - 0.0
        - 0.0
      bend: -1
```

| key | meaning |
| --- | --- |
| `chain` | three skin joints, each the parent of the next; the effector is `chain[2]`'s origin |
| `hinge.axis` | the knee/elbow axis in `chain[0]`'s frame (required) |
| `hinge.bend` | `1` or `-1`: which side of the axis the middle joint flexes to — test it, then flip |

There are no joint limits. A target out of reach leaves the limb straight, aimed at it.

## Rules

- `IkTargets` by entry name: `point` or `entity` + `offset`; `direction` is ignored on a chain. Only a
  chain with a target of weight above 0 is solved; no target poses byte for byte as without `ik:`.
- Solved in extract after clip, crossfade and layers: presentation only — the targets are hashed, the
  pose never is. `ParentJoint` sockets and `posed_joint_world` read the solved pose.
- `L1675`: a chain names a joint the mesh lacks (the help names the nearest). `L1676`: the three
  joints are not a parent chain. `L1677`: an entry kind that does not fit the body — a `parts` chain
  or an `aim` look-at on a skin, a `chain` on a voxel assembly. `L1137`: a malformed entry; `ground:`
  stays refused on skins with it.
- A skin followed by `SkinBone` parts ignores `ik:`.

## Gotchas

- **Sim-side socket reads (`pose_chain`, melee shapes) see the unbent pose.** Gameplay that must
  agree with a planted foot reads its own target, not the joint.
- **Root a chain at the limb's own upper joint.** A torso- or pelvis-rooted chain swings that whole
  subtree with it.
- An exactly straight limb has no knee direction: lower the body a centimetre past the lowest foot
  so every leg keeps a bend (the example's `KNEE_SLACK`).
- The cost is the game's to bound: clear the targets of distant figures; there is no engine LOD.

## Next

- `ludion docs voxel-animation` — `IkTargets`, fades, and IK on voxel assemblies.
- `ludion docs animation-layers` — the layers solved before IK.
- `ludion docs character-sockets` — `ParentJoint` and `posed_joint_world`.
