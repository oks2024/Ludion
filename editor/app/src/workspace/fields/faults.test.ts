import { describe, expect, it } from 'vitest'
import { parseWire } from '../../protocol/wireJson'
import raw from '../../../../../crates/ludion-components/tests/snapshots/component_schemas.json?raw'
import { resetComponent } from './changed.ts'
import { check } from './check.ts'
import { joinColour, splitColour } from './colour.ts'
import { fresh } from './fresh.ts'
import { editAt } from './mixed.ts'
import { childrenOf, deriveForm, type FieldNode } from './model.ts'
import { isRecord, resolve } from './schema.ts'
import { displayFor, toWrite } from './units.ts'

const SCHEMAS = parseWire(raw) as Record<string, unknown>

function finder(schema: unknown, values: readonly unknown[]) {
  const all: FieldNode[] = []
  const walk = (node: FieldNode): void => {
    all.push(node)
    childrenOf(node).forEach(walk)
  }
  deriveForm(schema, values).forEach(walk)
  return (pointer: string) => all.filter((n) => n.pointer === pointer)
}

describe('an optional part some objects lack', () => {
  const schema = {
    type: 'object',
    properties: {
      rim: { anyOf: [{ type: 'object', properties: { power: { type: 'number', default: 1 } } }, { type: 'null' }] },
    },
  }

  it('edits only the objects that have it', () => {
    const values = [{ rim: { power: 1 } }, {}, { rim: { power: 3 } }]
    const [node] = deriveForm(schema, values)
    expect(node).toMatchObject({ kind: 'optional', partly: true, inner: { kind: 'group', mixed: true } })
    const edit = editAt('/rim/power', 9, values, finder(schema, values))
    expect(edit).toEqual({ pointer: '/rim/power', values: [9, undefined, 9] })
  })
})

describe('brightness', () => {
  it('survives two hex edits', () => {
    const dim = joinColour({ ...splitColour([4, 0, 0]), hex: '#800000' }, [4, 0, 0])!
    const held = splitColour(dim, 4)
    expect(held.hex).toBe('#800000')
    expect(joinColour({ ...held, hex: '#ff0000' }, dim, 4)).toEqual([4, 0, 0])
  })
})

/** A value with every required setting filled, as a scene would hold it. */
function held(schema: unknown): unknown {
  const own = resolve(schema, schema)
  const value = fresh(own, schema)
  if (!isRecord(own.properties) || !isRecord(value)) return value ?? { index: 1, generation: 0 }
  for (const key of (own.required ?? []) as string[]) value[key] ??= { index: 1, generation: 0 }
  return value
}

describe('reset component', () => {
  it('passes the schema on every component', () => {
    const bad = Object.entries(SCHEMAS).flatMap(([name, schema]) => {
      const wrong = check(schema, resetComponent(schema, [held(schema)]).value)
      return wrong === null ? [] : [`${name}: ${wrong}`]
    })
    expect(bad).toEqual([])
  })

  it('keeps each object its own names and references', () => {
    const schema = SCHEMAS.PostProfile
    const one = { ...(held(schema) as object), name: 'night' }
    expect(resetComponent(schema, [one]).value).toMatchObject({ name: 'night' })
    expect(resetComponent(schema, [one, { ...one, name: 'day' }]).values).toMatchObject([{ name: 'night' }, { name: 'day' }])
  })
})

describe('tick counts', () => {
  it('reads a bigint', () => {
    const display = displayFor('ticks', 60)
    expect(display.toShown(120n)).toBe(2)
    expect(toWrite(2, 120n, display)).toBe(120n)
  })
})

describe('the names of a vector', () => {
  const axes = (component: string, pointer: string, value: unknown) => {
    const schema = SCHEMAS[component]
    const find = (nodes: ReturnType<typeof deriveForm>): unknown =>
      nodes.find((n) => n.pointer === pointer)
    return (find(deriveForm(schema, [value], component)) as { axes: string[] }).axes
  }

  it('says From and To for a range, and R G B for a colour', () => {
    expect(axes('ParticleEmitter', '/life', {})).toEqual(['From', 'To'])
    expect(axes('ParticleEmitter', '/speed', {})).toEqual(['From', 'To'])
    expect(axes('UiRect', '/size', {})).toEqual(['Width', 'Height'])
    expect(axes('UiRect', '/offset', {})).toEqual(['X', 'Y'])
    expect(axes('PostProcess', '/gamma', {})).toEqual(['R', 'G', 'B'])
  })
})
