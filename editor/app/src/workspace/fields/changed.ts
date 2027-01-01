// Putting values back to their default.

import { fresh } from './fresh.ts'
import { editAt, type Edit, type Find } from './mixed.ts'
import { at, parentOf, parts, same } from './pointer.ts'
import { isRecord, resolve } from './schema.ts'
import type { FieldNode } from './model.ts'

const oneOrEach = (pointer: string, values: readonly unknown[]): Edit =>
  values.every((v) => v !== undefined && same(v, values[0])) ? { pointer, value: values[0] } : { pointer, values }

/**
 * The write that resets `node` (a field or a whole group), or `null` when there is nothing to
 * write. A key that may be left out is removed, by writing its object without it.
 */
export function resetEdit(node: FieldNode, values: readonly unknown[], find?: Find): Edit | null {
  if (!node.changed) return null
  const key = parts(node.pointer).at(-1)
  if (node.removable && key !== undefined) {
    const parent = parentOf(node.pointer)
    const without = values.map((v) => {
      const held = at(v, parent)
      if (!isRecord(held)) return undefined
      const copy = { ...held }
      delete copy[key]
      return copy
    })
    if (without.some((w) => w !== undefined)) return oneOrEach(parent, without)
  }
  return node.defaultValue === undefined
    ? null
    : editAt(node.pointer, structuredClone(node.defaultValue), values, find)
}

/**
 * The write that resets a whole component. Each object keeps its required settings without a default
 * (a name, an object pointed at) and what the engine writes.
 */
export function resetComponent(schema: unknown, values: readonly unknown[]): Edit {
  const own = resolve(schema, schema)
  // A component that is one value (`Name`, `Parent`) has nothing to fall back to.
  if (!isRecord(own.properties) || 'x-entity-ref' in own) {
    return oneOrEach('', values.map((v) => structuredClone(v)))
  }
  const required = Array.isArray(own.required) ? own.required : []
  const kept = Object.entries(own.properties)
    .filter(([key, property]) => {
      const field = resolve(property, schema)
      return field['x-engine-written'] === true || (required.includes(key) && field.default === undefined)
    })
    .map(([key]) => key)
  return oneOrEach(
    '',
    values.map((held) => {
      const value = fresh(own, schema) as Record<string, unknown>
      for (const key of kept) if (isRecord(held) && held[key] !== undefined) value[key] = held[key]
      return value
    }),
  )
}
