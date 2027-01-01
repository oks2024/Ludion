// An object's place in the world, composed up its parents. Rotations are Euler XYZ degrees, as
// `Transform` has them. Shear from a scaled and turned parent is ignored.

export type Vec3 = readonly [number, number, number]
export type Euler = Vec3
export type Mat3 = readonly [Vec3, Vec3, Vec3]

export interface Pose {
  readonly translation: Vec3
  readonly rotation: Mat3
  readonly scale: Vec3
}

export const IDENTITY: Mat3 = [
  [1, 0, 0],
  [0, 1, 0],
  [0, 0, 1],
]

export function multiply(a: Mat3, b: Mat3): Mat3 {
  const row = (r: Vec3): Vec3 => [
    r[0] * b[0][0] + r[1] * b[1][0] + r[2] * b[2][0],
    r[0] * b[0][1] + r[1] * b[1][1] + r[2] * b[2][1],
    r[0] * b[0][2] + r[1] * b[1][2] + r[2] * b[2][2],
  ]
  return [row(a[0]), row(a[1]), row(a[2])]
}

export function apply(m: Mat3, v: Vec3): Vec3 {
  return [
    m[0][0] * v[0] + m[0][1] * v[1] + m[0][2] * v[2],
    m[1][0] * v[0] + m[1][1] * v[1] + m[1][2] * v[2],
    m[2][0] * v[0] + m[2][1] * v[1] + m[2][2] * v[2],
  ]
}

export function transpose(m: Mat3): Mat3 {
  return [
    [m[0][0], m[1][0], m[2][0]],
    [m[0][1], m[1][1], m[2][1]],
    [m[0][2], m[1][2], m[2][2]],
  ]
}

export function rotationOf([x, y, z]: Euler): Mat3 {
  const r = Math.PI / 180
  const [cx, sx] = [Math.cos(x * r), Math.sin(x * r)]
  const [cy, sy] = [Math.cos(y * r), Math.sin(y * r)]
  const [cz, sz] = [Math.cos(z * r), Math.sin(z * r)]
  const rx: Mat3 = [
    [1, 0, 0],
    [0, cx, -sx],
    [0, sx, cx],
  ]
  const ry: Mat3 = [
    [cy, 0, sy],
    [0, 1, 0],
    [-sy, 0, cy],
  ]
  const rz: Mat3 = [
    [cz, -sz, 0],
    [sz, cz, 0],
    [0, 0, 1],
  ]
  return multiply(multiply(rx, ry), rz)
}

function vec(value: unknown, fallback: Vec3): Vec3 {
  return Array.isArray(value) && value.length === 3 && value.every((v) => typeof v === 'number')
    ? [value[0] as number, value[1] as number, value[2] as number]
    : fallback
}

export function localPose(transform: unknown): Pose {
  const t = (typeof transform === 'object' && transform !== null ? transform : {}) as Record<string, unknown>
  return {
    translation: vec(t.translation, [0, 0, 0]),
    rotation: rotationOf(vec(t.rotation, [0, 0, 0])),
    scale: vec(t.scale, [1, 1, 1]),
  }
}

export function compose(parent: Pose, child: Pose): Pose {
  const scaled: Vec3 = [
    child.translation[0] * parent.scale[0],
    child.translation[1] * parent.scale[1],
    child.translation[2] * parent.scale[2],
  ]
  const turned = apply(parent.rotation, scaled)
  return {
    translation: [
      parent.translation[0] + turned[0],
      parent.translation[1] + turned[1],
      parent.translation[2] + turned[2],
    ],
    rotation: multiply(parent.rotation, child.rotation),
    scale: [
      parent.scale[0] * child.scale[0],
      parent.scale[1] * child.scale[1],
      parent.scale[2] * child.scale[2],
    ],
  }
}
