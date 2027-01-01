// Reading the JSON Schema the engine reports: references, optional wrappers and unions.

import type { FieldKeys } from './wire.ts'

export type Schema = Readonly<Record<string, unknown>> & FieldKeys

export function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
}

/** `node` with its `$ref` followed. What the field says beside the reference wins. */
export function resolve(node: unknown, root: unknown): Schema {
  let current: Record<string, unknown> = isRecord(node) ? node : {}
  for (let hop = 0; hop < 16; hop++) {
    const ref = current.$ref
    if (typeof ref !== 'string' || !ref.startsWith('#/')) break
    let target: unknown = root
    for (const part of ref.slice(2).split('/')) {
      target = isRecord(target) ? target[part.replace(/~1/g, '/').replace(/~0/g, '~')] : undefined
    }
    if (!isRecord(target)) break
    const beside = { ...current }
    delete beside.$ref
    current = { ...target, ...beside }
  }
  return current as Schema
}

export function typeOf(schema: Schema): string | null {
  const type = Array.isArray(schema.type) ? schema.type.find((t) => t !== 'null') : schema.type
  return typeof type === 'string' ? type : null
}

/** The "this" of a schema that says "this or nothing", or `null` for one that does not. */
export function nonNull(schema: Schema, root: unknown): Schema | null {
  if (Array.isArray(schema.anyOf)) {
    const branches = schema.anyOf.map((b) => resolve(b, root))
    const rest = branches.filter((b) => b.type !== 'null')
    if (rest.length !== 1 || branches.length !== 2) return null
    const beside: Record<string, unknown> = { ...schema }
    delete beside.anyOf
    delete beside.default
    return { ...rest[0], ...beside } as Schema
  }
  if (!Array.isArray(schema.type) || !schema.type.includes('null')) return null
  const inner: Record<string, unknown> = { ...schema, type: typeOf(schema) }
  delete inner.default
  return inner as Schema
}

export interface Branch {
  readonly key: string
  readonly description?: string
  /** `unit`: the value is the name. `wrapped`: `{name: payload}`. `tagged`: `{type: name, ...}`.
   *  `plain`: the payload itself, told apart by its type. */
  readonly form: 'unit' | 'wrapped' | 'tagged' | 'plain'
  readonly schema: Schema
}

/** The alternatives of a union or an enum, or `null` for any other schema. */
export function branches(schema: Schema, root: unknown): Branch[] | null {
  const list = Array.isArray(schema.oneOf)
    ? schema.oneOf
    : Array.isArray(schema.anyOf)
      ? schema.anyOf
      : Array.isArray(schema.enum)
        ? [schema]
        : null
  if (list === null) return null
  const found: Branch[] = []
  for (const raw of list) {
    const branch = resolve(raw, root)
    const description = typeof branch.description === 'string' ? branch.description : undefined
    const names = typeof branch.const === 'string' ? [branch.const] : branch.enum
    if (Array.isArray(names)) {
      for (const name of names) {
        found.push({ key: String(name), description, form: 'unit', schema: branch })
      }
      continue
    }
    const properties = isRecord(branch.properties) ? branch.properties : null
    const tag = properties === null ? undefined : resolve(properties.type, root).const
    const keys = properties === null ? [] : Object.keys(properties)
    if (typeof tag === 'string') {
      found.push({ key: tag, description, form: 'tagged', schema: branch })
    } else if (keys.length === 1 && Array.isArray(branch.required) && branch.required[0] === keys[0]) {
      found.push({ key: keys[0], description, form: 'wrapped', schema: resolve(properties![keys[0]], root) })
    } else if (typeOf(branch) !== null) {
      found.push({ key: typeOf(branch)!, description, form: 'plain', schema: branch })
    } else {
      return null
    }
  }
  return found
}

/** One entry per name: serde may write the same variant bare or with settings. */
export function variantNames(list: readonly Branch[]): string[] {
  return [...new Set(list.map((b) => b.key))]
}

/** The name of the alternative `value` is, or `null` when it is none of them. */
export function chosenName(list: readonly Branch[], value: unknown): string | null {
  for (const branch of list) {
    const is =
      branch.form === 'unit'
        ? value === branch.key
        : branch.form === 'wrapped'
          ? isRecord(value) && branch.key in value
          : branch.form === 'tagged'
            ? isRecord(value) && value.type === branch.key
            : branch.key === 'string'
              ? typeof value === 'string'
              : typeof value === 'number' || typeof value === 'bigint'
    if (is) return branch.key
  }
  return null
}
