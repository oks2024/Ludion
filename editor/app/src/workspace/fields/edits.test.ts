// What an edit writes: where objects lack the part on the way, and over every component.

import { readFileSync } from 'node:fs'
import { resolve as path } from 'node:path'
import { describe, expect, it } from 'vitest'
import { parseWire } from '../../protocol/wireJson'
import { check } from './check.ts'
import { fresh } from './fresh.ts'
import { editEach, type Edit } from './mixed.ts'
import { childrenOf, deriveForm, type FieldNode } from './model.ts'
import { at, same, withValue } from './pointer.ts'
import { isRecord, resolve } from './schema.ts'

const SCHEMAS = parseWire(
  readFileSync(path('../../crates/ludion-components/tests/snapshots/component_schemas.json'), 'utf8'),
) as Record<string, unknown>

function walk(nodes: readonly FieldNode[]): FieldNode[] {
  return nodes.flatMap((node) => [node, ...walk(childrenOf(node))])
}

function editing(component: string, values: readonly unknown[]) {
  const nodes = walk(deriveForm(SCHEMAS[component], values, component))
  const find = (pointer: string) => nodes.filter((n) => n.pointer === pointer)
  return {
    nodes,
    write: (pointer: string, value: unknown): Edit => editEach(pointer, () => value, values, find),
  }
}

const applied = (value: unknown, edit: Edit, object = 0): unknown => {
  const next = edit.values === undefined ? edit.value : edit.values[object]
  return next === undefined ? value : withValue(value, edit.pointer, next)
}

/** The required settings only, as a scene may hold a component. */
function least(schema: unknown): unknown {
  const own = resolve(schema, schema)
  const full = fresh(own, schema)
  if (!isRecord(own.properties) || !isRecord(full)) return full
  const required = (own.required ?? []) as string[]
  return Object.fromEntries(required.map((k) => [k, full[k] ?? { index: 1, generation: 0 }]))
}

describe('a part that is unset and shown from its default', () => {
  it.each([
    ['SkyBody', '/colors/1/0'],
    ['LightExposure', '/points/0/1'],
    ['Camera', '/projection/fov_y_deg'],
    ['DropShadow', '/shape/radius'],
    ['GroundMarker', '/shape/radius'],
  ])('is built from that default: %s%s', (component, pointer) => {
    const value = least(SCHEMAS[component])
    const { nodes, write } = editing(component, [value])
    if (!nodes.some((n) => pointer.startsWith(n.pointer))) return
    const next = applied(value, write(pointer, 0.25))
    expect(check(SCHEMAS[component], next)).toBeNull()
    expect(at(next, pointer)).toBe(0.25)
  })
})

describe('several objects that differ in what they hold', () => {
  it('each keep their own other values', () => {
    const values = [{}, { translation: [4, 5, 6] }]
    const edit = editing('Transform', values).write('/translation/0', 9)
    expect(applied(values[0], edit, 0)).toEqual({ translation: [9, 0, 0] })
    expect(applied(values[1], edit, 1)).toEqual({ translation: [9, 5, 6] })
  })
})

describe('every component, from its required settings alone', () => {
  it('stays valid after any one field is edited', () => {
    const bad: string[] = []
    for (const [name, schema] of Object.entries(SCHEMAS)) {
      const value = least(schema)
      // A stored value the schema already refuses is not the edit's fault.
      if (check(schema, value) !== null) continue
      const { nodes, write } = editing(name, [value])
      for (const node of nodes) {
        if (node.engineWritten || childrenOf(node).length > 0 || node.value === undefined || node.value === null) continue
        if (node.kind === 'group' || node.kind === 'optional') continue
        const next = applied(value, write(node.pointer, structuredClone(node.value)))
        const wrong = check(schema, next)
        if (wrong !== null) bad.push(`${name}${node.pointer}: ${wrong}`)
        else if (!same(at(next, node.pointer), node.value)) bad.push(`${name}${node.pointer}: not written`)
      }
    }
    expect(bad).toEqual([])
  })
})
