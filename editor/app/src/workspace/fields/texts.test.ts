import { describe, expect, it } from 'vitest'
import { parseWire } from '../../protocol/wireJson'
import raw from '../../../../../crates/ludion-components/tests/snapshots/component_schemas.json?raw'
import { isRecord, resolve } from './schema.ts'
import { applyTexts, textFor, TEXTS } from './texts.ts'
import { deriveForm } from './model.ts'

const SCHEMAS = parseWire(raw) as Record<string, unknown>

const LISTED = [
  'Transform', 'Mesh', 'MeshGrid', 'Sprite', 'Text', 'Visibility', 'Collider', 'Joint', 'JointMotor', 'Velocity',
  'PointLight', 'SpotLight', 'DirectionalLight', 'LightExposure', 'Environment', 'PostProcess', 'Rain', 'GiVolume',
  'Camera', 'CameraRig', 'CameraZone', 'Animation', 'ParticleEmitter', 'Trail', 'Decal', 'AudioEmitter',
  'AudioListener', 'AudioZone', 'CharacterMotor', 'NavAgent', 'PathFollower', 'PatrolFollower', 'Perceiver',
  'SpatialVolume', 'Terrain', 'Tilemap', 'UiRect', 'UiText', 'UiShape',
]

/** Written by the engine, which folds it away. */
const ENGINE = ['CameraRig.state']

/** Every path and option a schema reaches. */
function paths(root: unknown, name: string): Set<string> {
  const found = new Set<string>()
  const walk = (node: unknown, path: string, depth: number, isField: boolean): void => {
    if (depth > 12 || ENGINE.includes(path)) return
    const schema = resolve(node, root) as Record<string, unknown>
    if (isField) found.add(path)
    // A field that names an object is one control; a variant that holds one shows its numbers.
    if (isField && 'x-entity-ref' in schema) return
    if (typeof schema.const === 'string') found.add(`${path}=${schema.const}`)
    for (const value of (schema.enum as unknown[] | undefined) ?? []) {
      if (typeof value === 'string') found.add(`${path}=${value}`)
    }
    for (const key of ['anyOf', 'oneOf', 'allOf'] as const) {
      for (const branch of (schema[key] as unknown[] | undefined) ?? []) {
        const b = resolve(branch, root) as Record<string, unknown>
        const properties = b.properties as Record<string, Record<string, unknown>> | undefined
        const tag = properties?.type?.const
        const wrapped = Array.isArray(b.required) && b.required.length === 1 ? String(b.required[0]) : null
        if (typeof tag === 'string') {
          found.add(`${path}=${tag}`)
          for (const [k, v] of Object.entries(properties!)) if (k !== 'type') walk(v, `${path}.${k}`, depth + 1, true)
        } else if (properties && wrapped && Object.keys(properties).length === 1 && key !== 'allOf') {
          found.add(`${path}=${wrapped}`)
          const inner = resolve(properties[wrapped], root) as Record<string, unknown>
          if (isRecord(inner.properties)) walk(inner, path, depth + 1, false)
          else if (inner.type !== 'object') found.add(`${path}.${wrapped}`)
        } else walk(b, path, depth + 1, false)
      }
    }
    if (isRecord(schema.properties)) {
      for (const [k, v] of Object.entries(schema.properties)) walk(v, `${path}.${k}`, depth + 1, true)
    }
    if (isRecord(schema.additionalProperties)) walk(schema.additionalProperties, path, depth + 1, false)
    // A vector is one control; a list of settings has fields of its own.
    if (isRecord(schema.items)) walk(schema.items, path, depth + 1, false)
  }
  walk(root, name, 0, false)
  return found
}

const reached = new Map(LISTED.map((name) => [name, paths(SCHEMAS[name], name)]))
const table = Object.entries(TEXTS).map(([key, text]) => [key, typeof text === 'string' ? ['', text] : text] as const)

describe('texts', () => {
  it('names no field that the schema lacks', () => {
    const known = new Set([...reached.values()].flatMap((set) => [...set]))
    expect(table.map(([key]) => key).filter((key) => !known.has(key))).toEqual([])
  })

  it('has words for every field and option of the listed components', () => {
    const missing = [...reached.values()].flatMap((set) => [...set]).filter((path) => textFor(path) === null)
    expect(missing).toEqual([])
  })

  it('stays short and plain', () => {
    const banned = /\b(entity|component|lerp|albedo|inert|shader|world units|euler|quaternion)\b|\b(None|true|false)\b|`/i
    const bad = table.filter(([, [label, help]]) => help.length > 110 || banned.test(help) || banned.test(label === 'None' ? '' : label))
    expect(bad).toEqual([])
  })

  it('words a form, through variants and lists', () => {
    const form = applyTexts(
      deriveForm(SCHEMAS.Collider, [{ shape: { box: { half_extents: [1, 1, 1] } }, sensor: false }], 'Collider'),
      'Collider',
    )
    const sensor = form.find((node) => node.pointer === '/sensor')
    expect(sensor?.label).toBe('Trigger')
    const shape = form.find((node) => node.pointer === '/shape')
    expect(shape?.kind === 'variant' && shape.fields[0].help).toBe('Half the width, height and depth.')
  })
})
