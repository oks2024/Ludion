import { describe, expect, it } from 'vitest'
import { PATTERN_SCHEMA } from '../../editor/effects/patternSchema.ts'
import { parseWire } from '../../protocol/wireJson'
import raw from '../../../../../crates/ludion-components/tests/snapshots/component_schemas.json?raw'
import { fresh } from './fresh.ts'
import { childrenOf, deriveForm, type FieldNode } from './model.ts'
import { at, same, withValue } from './pointer.ts'
import { isRecord, resolve } from './schema.ts'

const SCHEMAS = parseWire(raw) as Record<string, unknown>

const GHOST = { index: 1, generation: 0 }

/** `value` with one entry in every empty list and map, and every optional switched on. */
function filled(node: FieldNode): unknown {
  switch (node.kind) {
    case 'list': {
      const held = Array.isArray(node.value) ? (node.value as unknown[]) : []
      if (held.length === 0) return [node.newItem ?? GHOST]
      return held.map((v, i) => (node.items[i] ? filled(node.items[i]) : v))
    }
    case 'map': {
      if (node.entries.length === 0) return { a: node.newEntry }
      return Object.fromEntries(node.entries.map((e) => [e.key, filled(e.node)]))
    }
    case 'group':
    case 'variant': {
      let out: unknown = isRecord(node.value) ? { ...node.value } : node.value
      for (const child of node.fields) {
        const next = filled(child)
        if (next === undefined) continue
        if (child.pointer === node.pointer) return next
        out = withValue(out, child.pointer.slice(node.pointer.length), next)
      }
      return out
    }
    case 'optional':
      return node.present ? filled(node.inner!) : node.enabled
    default:
      return node.value
  }
}

/** The values reached by choosing each variant anywhere in the form, once. */
function variants(schema: unknown, name: string): unknown[] {
  const found: unknown[] = []
  const seen = new Set<string>()
  const queue: unknown[] = [fresh(resolve(schema, schema), schema)]
  while (queue.length > 0 && found.length < 400) {
    let value = queue.shift()
    // Filling opens new parts, so a few rounds reach the inside of lists of lists.
    for (let round = 0; round < 4; round++) {
      const before = value
      const form = deriveForm(schema, [value], name)
      for (const node of form) {
        const next = filled(node)
        if (next === undefined) continue
        if (node.pointer === '') value = next
        else value = { ...(value as object), [node.pointer.slice(1)]: next }
      }
      if (same(value, before)) break
    }
    found.push(value)
    const walk = (node: FieldNode): void => {
      if (node.kind === 'variant') {
        for (const option of node.options) {
          // The last few steps only: a compound shape holds shapes without end.
          const key = `${node.pointer.replace(/\/\d+/g, '/*').split('/').slice(-3).join('/')}=${option.value}`
          if (seen.has(key)) continue
          seen.add(key)
          queue.push(put(value, node.pointer, option.write))
        }
      }
      childrenOf(node).forEach(walk)
    }
    deriveForm(schema, [value], name).forEach(walk)
  }
  return found
}

function put(value: unknown, pointer: string, next: unknown): unknown {
  if (pointer === '') return next
  const copy = structuredClone(value) as Record<string, unknown>
  const keys = pointer.slice(1).split('/')
  let target = copy
  for (const key of keys.slice(0, -1)) target = target[key] as Record<string, unknown>
  target[keys.at(-1)!] = next
  return copy
}

function leaves(nodes: readonly FieldNode[]): FieldNode[] {
  return nodes.flatMap((n) => {
    const below = childrenOf(n)
    return below.length === 0 ? [n] : [...(n.kind === 'variant' ? [n] : []), ...leaves(below)]
  })
}

function problems(leaf: FieldNode, value: unknown, where: string): string[] {
  const out: string[] = []
  if (leaf.kind === 'raw') out.push(`${where}: raw`)
  if (leaf.pointer !== '' && leaf.value !== undefined && at(value, leaf.pointer) === undefined && leaf.defaultValue === undefined) {
    out.push(`${where}: pointer does not resolve`)
  }
  if (leaf.kind === 'asset' && leaf.assetKinds.length === 0) out.push(`${where}: no asset kind`)
  if (leaf.kind === 'number' || (leaf.kind === 'vector' && leaf.element === 'number')) {
    const numbers = [leaf.value ?? []].flat() as number[]
    for (const n of [...numbers, ...([leaf.defaultValue ?? []].flat() as number[])]) {
      const low = leaf.hardMin !== null && (leaf.exclusiveMin ? n <= leaf.hardMin : n < leaf.hardMin)
      if (low || (leaf.hardMax !== null && n > leaf.hardMax)) out.push(`${where}: ${n} outside the limits`)
    }
  }
  if (leaf.kind === 'choice' && leaf.options.length === 0) out.push(`${where}: no options`)
  return out
}

function cover(schema: unknown, name: string, counts: Map<string, number>): string[] {
  const out: string[] = []
  const counted = new Set<string>()
  for (const value of variants(schema, name)) {
    for (const leaf of leaves(deriveForm(schema, [value], name))) {
      const where = `${name}${leaf.pointer}`
      out.push(...problems(leaf, value, where))
      const id = `${where.replace(/\/\d+/g, '/*')} ${leaf.kind}`
      if (!counted.has(id)) counts.set(leaf.kind, (counts.get(leaf.kind) ?? 0) + 1)
      counted.add(id)
    }
  }
  return [...new Set(out)]
}

describe('every schema draws as controls', () => {
  it('has the 138 registered components', () => {
    expect(Object.keys(SCHEMAS).length).toBeGreaterThanOrEqual(138)
  })

  it('draws every component in every variant with no raw leaf', () => {
    const counts = new Map<string, number>()
    const found = Object.entries(SCHEMAS).flatMap(([name, schema]) => cover(schema, name, counts))
    console.log('leaves per kind', Object.fromEntries([...counts].sort()))
    expect(found).toEqual([])
  }, 30_000)

  it('draws the pattern document with no raw leaf', () => {
    const counts = new Map<string, number>()
    const found = cover(PATTERN_SCHEMA, '', counts)
    console.log('pattern leaves per kind', Object.fromEntries([...counts].sort()))
    expect(found).toEqual([])
    expect(counts.size).toBeGreaterThan(3)
  })
})
