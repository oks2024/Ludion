// Whether a value typed or pasted as text fits the schema, said in words.

import { same } from './pointer.ts'
import { branches, chosenName, isRecord, nonNull, resolve, typeOf, variantNames } from './schema.ts'

const said = (path: string) => (path === '' ? 'The value' : `"${path.slice(1)}"`)

/**
 * What is wrong with `value`, or `null` when it fits. `before` is what is held now: a part that stays
 * as it was passes, as does a setting the schema lacks that is already there.
 */
export function check(node: unknown, value: unknown, root: unknown = node, path = '', before?: unknown): string | null {
  if (before !== undefined && same(value, before)) return null
  const was = (key: string | number): unknown => (before as Record<string, unknown> | undefined)?.[key]
  const schema = resolve(node, root)
  const inner = nonNull(schema, root)
  if (inner !== null) return value === null ? null : check(inner, value, root, path, before)
  const list = branches(schema, root)
  if (list !== null) {
    const name = chosenName(list, value)
    const branch = list.find((b) => b.key === name && (b.form === 'unit') === (typeof value === 'string' && b.key === value))
      ?? list.find((b) => b.key === name)
    if (branch === undefined) return `${said(path)} must be one of: ${variantNames(list).join(', ')}.`
    if (branch.form === 'unit') return null
    if (branch.form === 'wrapped') return check(branch.schema, (value as Record<string, unknown>)[branch.key], root, `${path}/${branch.key}`, was(branch.key))
    return check(branch.schema, value, root, path, before)
  }
  switch (typeOf(schema)) {
    case 'object': {
      if (!isRecord(value)) return `${said(path)} must be a group of settings in { }.`
      const properties = isRecord(schema.properties) ? schema.properties : null
      const required = Array.isArray(schema.required) ? (schema.required as string[]) : []
      const missing = required.find((key) => !(key in value) && (!isRecord(before) || key in before))
      if (missing !== undefined) return `${said(path)} needs "${missing}".`
      for (const [key, held] of Object.entries(value)) {
        const own = properties?.[key] ?? (isRecord(schema.additionalProperties) ? schema.additionalProperties : undefined)
        if (own === undefined) {
          if (properties === null || key === 'type' || was(key) !== undefined) continue
          return `${said(path)} has no setting called "${key}". Check the spelling.`
        }
        const wrong = check(own, held, root, `${path}/${key}`, was(key))
        if (wrong !== null) return wrong
      }
      return null
    }
    case 'array': {
      if (!Array.isArray(value)) return `${said(path)} must be a list in [ ].`
      const min = schema.minItems as number | undefined
      const max = schema.maxItems as number | undefined
      if (min !== undefined && value.length < min) return `${said(path)} needs at least ${min} entries.`
      if (max !== undefined && value.length > max) return `${said(path)} takes at most ${max} entries.`
      for (const [i, held] of value.entries()) {
        const wrong = check(schema.items, held, root, `${path}/${i}`, was(i))
        if (wrong !== null) return wrong
      }
      return null
    }
    case 'integer':
    case 'number': {
      if (typeof value === 'bigint') return null
      if (typeof value !== 'number') return `${said(path)} must be a number.`
      if (typeOf(schema) === 'integer' && !Number.isInteger(value)) return `${said(path)} must be a whole number.`
      const { minimum, maximum, exclusiveMinimum } = schema as Record<string, number | undefined>
      if (minimum !== undefined && value < minimum) return `${said(path)} must be ${minimum} or more.`
      if (exclusiveMinimum !== undefined && value <= exclusiveMinimum) return `${said(path)} must be above ${exclusiveMinimum}.`
      if (maximum !== undefined && value > maximum) return `${said(path)} must be ${maximum} or less.`
      return null
    }
    case 'boolean':
      return typeof value === 'boolean' ? null : `${said(path)} must be true or false.`
    case 'string':
      return typeof value === 'string' ? null : `${said(path)} must be text in quotes.`
    default:
      return null
  }
}
