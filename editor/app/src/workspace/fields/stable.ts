// Keeping what did not change as the same object, so that it is neither derived nor drawn again.

import { useRef } from 'react'
import { same } from './pointer.ts'

const plain = (v: unknown): v is Record<string, unknown> =>
  typeof v === 'object' && v !== null && Object.getPrototypeOf(v) === Object.prototype

/** `next`, with every part equal to the one in `before` taken from `before`. */
export function reuse<T>(before: unknown, next: T): T {
  if (Object.is(before, next)) return next
  if (Array.isArray(next) && Array.isArray(before)) {
    const out = next.map((v, i) => reuse(before[i], v))
    return (out.length === before.length && out.every((v, i) => Object.is(v, before[i])) ? before : out) as T
  }
  if (next instanceof Map && before instanceof Map) {
    const out = new Map([...next].map(([k, v]) => [k, reuse(before.get(k), v)]))
    return (out.size === before.size && [...out].every(([k, v]) => Object.is(v, before.get(k))) ? before : out) as T
  }
  if (plain(next) && plain(before)) {
    const out = Object.fromEntries(Object.entries(next).map(([k, v]) => [k, reuse(before[k], v)]))
    const keys = Object.keys(out)
    return (keys.length === Object.keys(before).length && keys.every((k) => k in before && Object.is(out[k], before[k]))
      ? before
      : out) as T
  }
  return next
}

export function useShared<T>(next: T): T {
  const held = useRef(next)
  held.current = reuse(held.current, next)
  return held.current
}

/** The values as first seen, for as long as new arrays hold the same content. */
export function useStableValues(values: readonly unknown[]): readonly unknown[] {
  const held = useRef(values)
  const before = held.current
  if (before !== values && !(before.length === values.length && before.every((v, i) => same(v, values[i])))) {
    held.current = values
  }
  return held.current
}
