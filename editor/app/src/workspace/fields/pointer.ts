// JSON Pointers into a component's value, and equality of wire values.

import { isRecord } from './schema.ts'

export function join(pointer: string, key: string | number): string {
  return `${pointer}/${String(key).replace(/~/g, '~0').replace(/\//g, '~1')}`
}

export function parts(pointer: string): string[] {
  return pointer === '' ? [] : pointer.slice(1).split('/').map((p) => p.replace(/~1/g, '/').replace(/~0/g, '~'))
}

export function parentOf(pointer: string): string {
  return pointer.slice(0, Math.max(0, pointer.lastIndexOf('/')))
}

export function step(value: unknown, key: string): unknown {
  if (Array.isArray(value)) return value[Number(key)]
  return isRecord(value) ? value[key] : undefined
}

/** The value at `pointer`, or `undefined` when nothing is there. */
export function at(value: unknown, pointer: string): unknown {
  return parts(pointer).reduce(step, value)
}

/** `value` with `next` at `pointer`, building what is missing on the way. */
export function withValue(value: unknown, pointer: string, next: unknown): unknown {
  const [head, ...rest] = parts(pointer)
  if (head === undefined) return next
  const tail = rest.reduce<string>((p, k) => join(p, k), '')
  if (Array.isArray(value)) {
    const copy = [...value]
    copy[Number(head)] = withValue(copy[Number(head)], tail, next)
    return copy
  }
  const copy: Record<string, unknown> = isRecord(value) ? { ...value } : {}
  copy[head] = withValue(copy[head], tail, next)
  return copy
}

/** Equality as the engine sees it: floats to `f32`, whole numbers whether `number` or `bigint`. */
export function same(a: unknown, b: unknown): boolean {
  if (a === b) return true
  if (typeof a === 'number' && typeof b === 'number') return Math.fround(a) === Math.fround(b)
  if (typeof a === 'bigint' || typeof b === 'bigint') {
    return (typeof a === 'number' || typeof a === 'bigint') && (typeof b === 'number' || typeof b === 'bigint') && String(a) === String(b)
  }
  if (Array.isArray(a)) return Array.isArray(b) && a.length === b.length && a.every((v, i) => same(v, b[i]))
  if (!isRecord(a) || !isRecord(b)) return false
  const keys = new Set([...Object.keys(a), ...Object.keys(b)])
  return [...keys].every((k) => same(a[k], b[k]))
}
