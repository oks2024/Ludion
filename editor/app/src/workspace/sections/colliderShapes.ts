// Reading and building the simple collider shapes, and comparing them by meaning.

import { same } from '../fields/pointer.ts'

export type Vec = readonly number[]
export type Kind = 'box' | 'sphere' | 'capsule' | 'cylinder' | 'circle' | 'aabb'

/** One simple shape, off the object's middle or not; a lone part of a compound reads as this. */
export interface Simple {
  readonly kind: Kind
  readonly data: Readonly<Record<string, unknown>>
  readonly offset: Vec
}

const SIMPLE: readonly string[] = ['box', 'sphere', 'capsule', 'cylinder', 'circle', 'aabb']
const NOTHING: Vec = [0, 0, 0]
/** What a collider without a shape has. */
export const DEFAULT_SHAPE = { circle: { radius: 0.5 } }
const CLOSE = 5e-4

/** `null`: a shape made by hand, which has no size to set. */
export function simpleShape(shape: unknown): Simple | null {
  const [kind, data] = Object.entries((shape ?? DEFAULT_SHAPE) as object)[0] ?? []
  if (kind === 'compound') {
    const parts = (data as { parts?: { shape?: object; translation?: Vec; rotation?: Vec }[] }).parts ?? []
    const part = parts.length === 1 ? parts[0]! : undefined
    // The engine writes a zero `rotation` on a part that had none.
    if (part?.shape === undefined || part.rotation?.some((v) => v !== 0)) return null
    const inner = simpleShape(part.shape)
    return inner && { ...inner, offset: part.translation ?? NOTHING }
  }
  if (kind === undefined || !SIMPLE.includes(kind)) return null
  return { kind: kind as Kind, data: data as Record<string, unknown>, offset: NOTHING }
}

export function isFlatKind(kind: Kind): boolean {
  return kind === 'circle' || kind === 'aabb'
}

const round = (value: number) => Math.round(value * 10_000) / 10_000

/** Full widths of a shape the fitter made: two for a flat one. */
export function widthsOf({ kind, data }: Simple): number[] {
  const { radius = 0, half_height = 0, half_extents = [] } = data as {
    radius?: number
    half_height?: number
    half_extents?: number[]
  }
  if (kind === 'box' || kind === 'aabb') return half_extents.map((v) => v * 2)
  if (kind === 'sphere') return [radius * 2, radius * 2, radius * 2]
  if (kind === 'circle') return [radius * 2, radius * 2]
  const tall = kind === 'capsule' ? (half_height + radius) * 2 : half_height * 2
  return [radius * 2, tall, radius * 2]
}

/** The shape of `kind` that holds something of these widths, moved by `offset`. */
export function shapeOf(kind: Kind, widths: readonly number[], offset: Vec = NOTHING): Record<string, unknown> {
  const [x = 0, y = 0, z = 0] = widths
  let data: Record<string, unknown>
  if (kind === 'box' || kind === 'aabb') data = { half_extents: widths.map((v) => round(v / 2)) }
  else if (kind === 'sphere') data = { radius: round(Math.max(x, y, z) / 2) }
  else if (kind === 'circle') data = { radius: round(Math.max(x, y) / 2) }
  else if (kind === 'cylinder') data = { half_height: round(y / 2), radius: round(Math.max(x, z) / 2) }
  else {
    const radius = Math.min(Math.max(x, z), y) / 2
    data = { half_height: round(Math.max(y / 2 - radius, 0.001)), radius: round(radius) }
  }
  const shape = { [kind]: data }
  return offset.some((v) => v !== 0) ? { compound: { parts: [{ shape, translation: offset }] } } : shape
}

const metres = (value: number) => String(Number(value.toFixed(2)))

/** What was done, for the sentence beside the button. */
export function sizeText(shape: unknown): string {
  const simple = simpleShape(shape)!
  const widths = widthsOf(simple)
  const [x, y] = widths.map(metres)
  if (simple.kind === 'box' || simple.kind === 'aabb') return `Sized to ${widths.map(metres).join(' x ')} m.`
  if (simple.kind === 'sphere') return `Sized to a ball ${x} m across.`
  if (simple.kind === 'circle') return `Sized to a circle ${x} m across.`
  return `Sized to a ${simple.kind} ${x} m wide and ${y} m tall.`
}

function close(a: unknown, b: unknown): boolean {
  if (typeof a === 'number' && typeof b === 'number') return Math.abs(a - b) < CLOSE
  if (Array.isArray(a) && Array.isArray(b)) return a.length === b.length && a.every((v, i) => close(v, b[i]))
  return same(a, b)
}

export function sameShape(a: unknown, b: unknown): boolean {
  const one = simpleShape(a)
  const other = simpleShape(b)
  if (one === null || other === null) return same(a, b)
  const keys = Object.keys({ ...one.data, ...other.data })
  return one.kind === other.kind && close(one.offset, other.offset) && keys.every((k) => close(one.data[k], other.data[k]))
}

/** Whether two collider values have the same shape and movement. */
export function sameCollider(a: unknown, b: unknown): boolean {
  const one = (a ?? {}) as { shape?: unknown; body?: unknown }
  const other = (b ?? {}) as { shape?: unknown; body?: unknown }
  return sameShape(one.shape ?? DEFAULT_SHAPE, other.shape ?? DEFAULT_SHAPE) && same(one.body ?? 'static', other.body ?? 'static')
}
