// A collider the size of what is seen. Collision ignores `Transform.scale`, the object's own and its
// parents' (`ludion docs physics`, "Collision ignores `Transform.scale`"; `L1290`;
// `report_scaled_colliders` in `ludion-engine`), so the scale is multiplied into the shape.
//
// The size comes from, in order: the built-in shape (unit sized) or a Sprite's `size`; the model
// file's own size; the world box with the object's rotation taken out. Where the model's middle is
// comes from the world box, else from how the format places its origin.

import { apply, transpose, type Mat3, type Pose, type Vec3 } from './pose.ts'
import type { SizeFacts } from './plan.ts'

export interface FitInput {
  readonly components: Readonly<Record<string, unknown>>
  /** The object's pose in the world. */
  readonly pose: Pose
  readonly size: SizeFacts
  /** The two axes a flat scene plays on; `null` for a 3D one. */
  readonly flat: 'xy' | 'xz' | null
  readonly body?: 'static' | 'kinematic'
  readonly sensor?: boolean
}

export interface Fit {
  readonly value: Record<string, unknown>
  /** Whether the shape only works in a scene with a `physics:` block. */
  readonly solid: boolean
  /** Where the size came from. */
  readonly from: 'shape' | 'model' | 'bounds' | 'default'
  readonly notes: string[]
}

type Kind = 'box' | 'sphere' | 'capsule' | 'cylinder'

interface Extent {
  /** Full widths in the object's own axes, before scale. */
  size: Vec3
  /** Middle of the visible thing from the object's origin, before scale. */
  centre: Vec3
  from: Fit['from']
  kind: Kind
}

const NOTHING: Vec3 = [0, 0, 0]
const ONE: Vec3 = [1, 1, 1]
/** A flat shape still needs some thickness. */
const THIN = 0.04
const SMALL = 0.001

function obj(value: unknown): Record<string, unknown> {
  return typeof value === 'object' && value !== null ? (value as Record<string, unknown>) : {}
}

function round(value: number): number {
  return Math.round(value * 10_000) / 10_000
}

function axisAligned(m: Mat3): boolean {
  return m.every((row) => row.every((v) => Math.abs(v) < 1e-6 || Math.abs(Math.abs(v) - 1) < 1e-6))
}

/** The world box read back into the object's axes: exact when it is not turned off the axes. */
function fromBounds(size: SizeFacts, pose: Pose): { size: Vec3; centre: Vec3; exact: boolean } | null {
  const b = size.bounds
  if (b === undefined) return null
  const inverse = transpose(pose.rotation)
  const middle: Vec3 = [0, 1, 2].map((i) => (b.min[i]! + b.max[i]!) / 2 - pose.translation[i]!) as unknown as Vec3
  const local = apply(inverse, middle)
  const world: Vec3 = [b.max[0] - b.min[0], b.max[1] - b.min[1], b.max[2] - b.min[2]]
  const turned = apply(inverse.map((row) => row.map(Math.abs)) as unknown as Mat3, world)
  const unscale = (v: Vec3): Vec3 =>
    v.map((x, i) => (pose.scale[i] === 0 ? 0 : x / Math.abs(pose.scale[i]!))) as unknown as Vec3
  const centre = local.map((x, i) => (pose.scale[i] === 0 ? 0 : x / pose.scale[i]!)) as unknown as Vec3
  return { size: unscale(turned), centre, exact: axisAligned(pose.rotation) }
}

function extentOf(input: FitInput, notes: string[]): Extent {
  const { components, pose, size } = input
  const sprite = components.Sprite === undefined ? null : obj(components.Sprite)
  const mesh = components.Mesh === undefined ? null : obj(components.Mesh)
  const shape = mesh === null ? undefined : (mesh.shape ?? 'cube')
  const character = components.NavAgent !== undefined || components.PatrolFollower !== undefined

  if (shape === 'cube') return { size: ONE, centre: NOTHING, from: 'shape', kind: character ? 'capsule' : 'box' }
  if (shape === 'sphere') return { size: ONE, centre: NOTHING, from: 'shape', kind: 'sphere' }
  if (shape === 'plane') return { size: [1, 0, 1], centre: NOTHING, from: 'shape', kind: 'box' }

  if (mesh !== null) {
    const source = obj(shape)
    const onGround = 'voxel' in source || 'assembly' in source
    const kind: Kind = character || components.Animation !== undefined ? 'capsule' : 'box'
    const seen = fromBounds(size, pose)
    if (size.asset !== undefined) {
      const centre = seen?.centre ?? (onGround ? ([0, size.asset[1] / 2, 0] as Vec3) : NOTHING)
      if (seen === null && !onGround) {
        notes.push('The middle of this model is not known, so the collider is centred on the object.')
      }
      return { size: size.asset, centre, from: 'model', kind }
    }
    if (seen !== null) {
      if (!seen.exact) notes.push('The object is turned, so the collider may be bigger than what you see.')
      return { size: seen.size, centre: seen.centre, from: 'bounds', kind }
    }
  }

  if (sprite !== null) {
    const [w, h] = Array.isArray(sprite.size) ? (sprite.size as number[]) : [1, 1]
    if (!Array.isArray(sprite.size) && sprite.atlas != null) {
      notes.push('The picture has no size set, so the collider is 1 by 1. Set the sprite size for a closer fit.')
    }
    return { size: [w!, h!, Math.min(w!, h!)], centre: NOTHING, from: 'shape', kind: 'box' }
  }

  const seen = fromBounds(size, pose)
  if (seen !== null) return { size: seen.size, centre: seen.centre, from: 'bounds', kind: 'box' }
  notes.push('The size of this object is not known, so the collider is 1 metre across. Resize it in the Inspector.')
  return { size: ONE, centre: NOTHING, from: 'default', kind: 'box' }
}

export function fitCollider(input: FitInput): Fit {
  const notes: string[] = []
  const extent = extentOf(input, notes)
  const scale = input.pose.scale.map(Math.abs) as unknown as Vec3
  const size = extent.size.map((v, i) => Math.max(v * scale[i]!, SMALL)) as unknown as Vec3
  const centre = extent.centre.map((v, i) => v * input.pose.scale[i]!) as unknown as Vec3
  const offset = centre.some((v, i) => Math.abs(v) > 0.01 * size[i]!)
  let body = input.body ?? (input.components.NavAgent !== undefined ? 'kinematic' : 'static')
  // A solid static body under a Parent gets none (`L1222`).
  if (input.flat === null && input.components.Parent !== undefined) body = 'kinematic'
  const wrap = (shape: Record<string, unknown>): Record<string, unknown> => ({
    shape,
    body,
    ...(input.sensor === true ? { sensor: true } : {}),
  })
  const scaled = scale.some((v) => Math.abs(v - 1) > 1e-6)

  if (input.flat !== null) {
    const second = input.flat === 'xy' ? 1 : 2
    const turn = input.pose.rotation
    const seen = apply(turn.map((row) => row.map(Math.abs)) as unknown as Mat3, size)
    const middle = apply(turn, centre)
    if (!axisAligned(turn)) {
      notes.push('The object is turned, and a flat collider cannot turn, so this is the closest fit.')
    }
    if (Math.abs(middle[0]) > 0.01 * seen[0] || Math.abs(middle[second]) > 0.01 * seen[second]) {
      notes.push('A flat collider cannot be moved off the middle of the object, so it does not line up exactly.')
    }
    const half = [round(seen[0] / 2), round(seen[second] / 2)]
    return { value: wrap({ aabb: { half_extents: half } }), solid: false, from: extent.from, notes }
  }

  if (scaled) {
    notes.push('The collider is sized to the object as it is now. If you change its Scale, add the collider again.')
  }
  let shape: Record<string, unknown>
  let kind = extent.kind
  if (kind === 'sphere' && Math.max(...size) > 1.01 * Math.min(...size)) {
    kind = 'box'
    notes.push('The sphere is stretched, so a box fits it better.')
  }
  switch (kind) {
    case 'sphere':
      shape = { sphere: { radius: round(Math.max(...size) / 2) } }
      break
    case 'capsule': {
      const radius = Math.min(Math.max(size[0], size[2]), size[1]) / 2
      shape = { capsule: { half_height: round(Math.max(size[1] / 2 - radius, SMALL)), radius: round(radius) } }
      break
    }
    case 'cylinder':
      shape = { cylinder: { half_height: round(size[1] / 2), radius: round(Math.max(size[0], size[2]) / 2) } }
      break
    default:
      shape = { box: { half_extents: size.map((v) => round(Math.max(v, THIN) / 2)) } }
  }
  if (offset) {
    shape = { compound: { parts: [{ shape, translation: centre.map(round) }] } }
  }
  return { value: wrap(shape), solid: true, from: extent.from, notes }
}
