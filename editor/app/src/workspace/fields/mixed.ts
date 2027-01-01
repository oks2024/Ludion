// Several selected objects: where they differ, and what one edit writes to them.

import { at, join, parts, same } from './pointer.ts'
import { isRecord } from './schema.ts'
import type { FieldNode } from './model.ts'

/** One write through the edit port: the same to every selected object, or one value each, where
 *  `undefined` leaves that object alone. */
export type Edit =
  | { readonly pointer: string; readonly value: unknown; readonly values?: undefined }
  | { readonly pointer: string; readonly values: readonly unknown[]; readonly value?: undefined }

/** Where a form writes. `pointer` is a JSON Pointer into the value; `''` is the whole of it. */
export interface FieldPort {
  /** Shows a value while it is being dragged. */
  preview(pointer: string, value: unknown): void
  /** One undo step. */
  commit(pointer: string, value: unknown): void
  /** `preview` with one value per selected object; `undefined` leaves that object alone. */
  previewEach(pointer: string, values: readonly unknown[]): void
  /** `commit` with one value per selected object, as one undo step. */
  commitEach(pointer: string, values: readonly unknown[]): void
  /** Takes the preview back: every object shows its own value again. */
  cancel(): void
}

export function send(port: FieldPort, kind: 'preview' | 'commit', edit: Edit): void {
  if (edit.values === undefined) port[kind](edit.pointer, edit.value)
  else if (edit.values.some((v) => v !== undefined)) port[`${kind}Each`](edit.pointer, edit.values)
}

/** The drawn nodes at a pointer, outermost first. */
export type Find = (pointer: string) => readonly FieldNode[]

const NOWHERE: Find = () => []

/** What a control shows where nothing is held and the schema gives no default. */
function blank(node: FieldNode): unknown {
  if (node.kind === 'vector') return Array.from({ length: node.size }, () => (node.element === 'switch' ? false : 0))
  if (node.kind === 'colour') return node.alpha ? [1, 1, 1, 1] : [1, 1, 1]
  return undefined
}

/** The pointers that differ between `values`, down to the smallest differing part. */
export function mixedPointers(values: readonly unknown[]): ReadonlySet<string> {
  const found = new Set<string>()
  const walk = (pointer: string, here: readonly unknown[]): void => {
    const [first, ...rest] = here
    if (rest.every((v) => same(v, first))) return
    found.add(pointer)
    const records = here.every(isRecord)
    const arrays = here.every((v) => Array.isArray(v) && v.length === (first as unknown[]).length)
    if (!records && !arrays) return
    for (const key of new Set(here.flatMap((v) => Object.keys(v as object)))) {
      walk(join(pointer, key), here.map((v) => (v as Record<string, unknown>)[key]))
    }
  }
  if (values.length > 1) walk('', values)
  return found
}

const LEAVE = Symbol('leave')

const holds = (v: unknown): v is object => isRecord(v) || Array.isArray(v)

/**
 * Writes at `pointer` what `change` makes of each object's own value there. Each object keeps its
 * other values; what it does not hold is taken from what the form shows for it (`find`). An object
 * without the optional part, list item or map entry on the way is left alone. A pointer can only be
 * written where its parent exists, so the write moves up to the deepest part all of them hold.
 */
export function editEach(
  pointer: string,
  change: (held: unknown, object: number) => unknown,
  values: readonly unknown[],
  find: Find = NOWHERE,
): Edit {
  const keys = parts(pointer)
  const prefix = (length: number) => keys.slice(0, length).reduce(join, '')
  const shownAt = (length: number): unknown => {
    for (let n = length; n >= 0; n -= 1) {
      const node = find(prefix(n))[0]
      if (node === undefined) continue
      const found = at(node.defaultValue !== undefined ? node.defaultValue : (node.value ?? blank(node)), keys.slice(n, length).reduce(join, ''))
      return structuredClone(found)
    }
    return undefined
  }
  /** What the object shows `length` steps down, given what it stores there. */
  const effective = (stored: unknown, length: number): unknown => {
    if (stored !== undefined && stored !== null) return stored
    if (length < keys.length) {
      const optional = find(prefix(length)).find((n) => n.kind === 'optional')
      if (optional && (stored === null || optional.defaultValue === null || optional.defaultValue === undefined)) {
        return LEAVE
      }
    }
    if (length > 0 && find(prefix(length - 1)).some((n) => n.kind === 'list' || n.kind === 'map')) return LEAVE
    return stored === null ? null : shownAt(length)
  }
  const build = (current: unknown, length: number, object: number): unknown => {
    if (current === LEAVE) return LEAVE
    if (length === keys.length) {
      const next = change(current, object)
      return next === undefined ? LEAVE : next
    }
    const key = keys[length]
    const holder: unknown = holds(current) ? current : {}
    const child = (holder as Record<string, unknown>)[key]
    const built = build(effective(child, length + 1), length + 1, object)
    if (built === LEAVE) return LEAVE
    if (Array.isArray(holder)) {
      const copy = [...holder]
      copy[Number(key)] = built
      return copy
    }
    return { ...(holder as object), [key]: built }
  }

  const built = values.map((v, i) => build(effective(v, 0), 0, i))
  let depth = keys.length
  values.forEach((v, i) => {
    if (built[i] === LEAVE) return
    while (depth > 0 && !holds(at(v, prefix(depth - 1)))) depth -= 1
  })
  const target = prefix(depth)
  const out = built.map((b) => (b === LEAVE ? undefined : at(b, target)))
  return out.every((v) => v !== undefined && same(v, out[0]))
    ? { pointer: target, value: out[0] }
    : { pointer: target, values: out }
}

/** One value for every object. */
export function editAt(pointer: string, value: unknown, values: readonly unknown[], find?: Find): Edit {
  return editEach(pointer, () => value, values, find)
}

/** The write for a field, or for one axis of a vector: the other axes of each object stay. */
export function editFor(
  node: FieldNode,
  axis: number | null,
  value: unknown,
  values: readonly unknown[],
  find: Find = (pointer) => (pointer === node.pointer ? [node] : []),
): Edit {
  return editAt(axis === null ? node.pointer : join(node.pointer, axis), value, values, find)
}
