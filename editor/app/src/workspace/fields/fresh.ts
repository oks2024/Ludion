// What a value that did not exist before holds: a new list item, a switched-on option, a chosen
// variant.

import { branches, isRecord, nonNull, resolve, typeOf, type Branch, type Schema } from './schema.ts'

/** Starting values for fields the schema gives no default and zero would be useless or refused. */
const BY_NAME: Readonly<Record<string, unknown>> = {
  fov_y_deg: 60,
  height: 10,
  radius: 0.5,
  thickness: 0.1,
  size: [1, 1],
  'polygon.points': [[0, -0.5], [0.5, 0.5], [-0.5, 0.5]],
  'polyline.points': [[-0.5, 0], [0.5, 0]],
  'line.from': [-0.5, 0],
  'line.to': [0.5, 0],
  'convex.points': [[0, 0.5, 0], [-0.5, -0.5, 0.5], [0.5, -0.5, 0.5], [0, -0.5, -0.5]],
}

function number(schema: Schema, guess: number): number {
  const integer = typeOf(schema) === 'integer'
  const min = schema.minimum as number | undefined
  const max = schema.maximum as number | undefined
  const over = schema.exclusiveMinimum as number | undefined
  const range = schema['x-ui-range'] as readonly [number, number] | undefined
  let value = guess
  if (range !== undefined && (value < range[0] || value > range[1])) value = range[0]
  if (min !== undefined && value < min) value = min
  if (over !== undefined && value <= over) value = over + (integer ? 1 : 0.1)
  if (max !== undefined && value > max) value = max
  return value
}

/** The value that chooses `branch`. */
export function chosenValue(branch: Branch, root: unknown, depth = 0): unknown {
  if (branch.form === 'unit') return branch.key
  if (branch.form === 'wrapped') {
    return { [branch.key]: fresh(branch.schema, root, branch.key, branch.key, depth + 1) ?? {} }
  }
  if (branch.form === 'tagged') {
    return { type: branch.key, ...object(branch.schema, root, branch.key, depth, 'type') }
  }
  return fresh(branch.schema, root, '', '', depth + 1)
}

function object(schema: Schema, root: unknown, owner: string, depth: number, skip?: string): Record<string, unknown> {
  const built: Record<string, unknown> = {}
  const required = Array.isArray(schema.required) ? schema.required : []
  for (const [key, raw] of Object.entries(isRecord(schema.properties) ? schema.properties : {})) {
    const property = resolve(raw, root)
    const declared = property.default
    const wanted = required.includes(key) || (declared !== undefined && declared !== null)
    if (key === skip || !wanted) continue
    const value = fresh(property, root, key, owner, depth + 1)
    if (value !== undefined) built[key] = value
  }
  return built
}

/** The starting value of `schema`. `undefined`: only the user can say (an object to point at). */
export function fresh(node: unknown, root: unknown, key = '', owner = '', depth = 0): unknown {
  const schema = resolve(node, root)
  if (schema.default !== undefined && schema.default !== null) return structuredClone(schema.default)
  if (depth > 12 || schema['x-entity-ref' as keyof Schema] !== undefined) return undefined
  const inner = nonNull(schema, root)
  if (inner !== null) return fresh(inner, root, key, owner, depth + 1)
  const named = BY_NAME[`${owner}.${key}`] ?? BY_NAME[key]
  const union = branches(schema, root)
  if (union !== null) return chosenValue(union[0], root, depth)
  switch (typeOf(schema)) {
    case 'object':
      return object(schema, root, key, depth)
    case 'array': {
      if (Array.isArray(named)) return structuredClone(named)
      const count = typeof schema.minItems === 'number' ? schema.minItems : 0
      return Array.from({ length: count }, () => fresh(schema.items, root, '', key, depth + 1))
    }
    case 'integer':
    case 'number':
      return number(schema, typeof named === 'number' ? named : 0)
    case 'boolean':
      return false
    case 'string':
      return ''
    default:
      return undefined
  }
}
