import { readFileSync } from 'node:fs'
import { fileURLToPath } from 'node:url'
import { describe, expect, it } from 'vitest'
import { PROBED, objectType } from './objectType.ts'

const SCHEMAS = JSON.parse(
  readFileSync(
    fileURLToPath(
      new URL(
        '../../../../../crates/ludion-components/tests/snapshots/component_schemas.json',
        import.meta.url,
      ),
    ),
  ).toString(),
) as Record<string, unknown>

const typeOf = (components: string[], facts = { prefabRoot: false, children: false }) =>
  objectType((name) => components.includes(name), facts).type

describe('objectType', () => {
  it('judges an object by the first line of the table that fits', () => {
    expect(typeOf(['Camera', 'Mesh'])).toBe('camera')
    expect(typeOf(['DirectionalLight'])).toBe('sun')
    expect(typeOf(['SpotLight'])).toBe('lamp')
    expect(typeOf(['PointLight', 'Mesh'])).toBe('lamp')
    expect(typeOf(['ParticleEmitter'])).toBe('effect')
    expect(typeOf(['AudioEmitter'])).toBe('sound')
    expect(typeOf(['NoiseZone'])).toBe('zone')
    expect(typeOf(['UiList'])).toBe('interface')
    expect(typeOf(['Mesh', 'CharacterMotor'])).toBe('character')
    expect(typeOf(['Sprite'])).toBe('image')
    expect(typeOf(['Terrain'])).toBe('shape')
  })

  it('falls back on a prefab, a group, then a plain object', () => {
    expect(typeOf([], { prefabRoot: true, children: true })).toBe('prefab')
    expect(typeOf([], { prefabRoot: false, children: true })).toBe('folder')
    expect(typeOf([])).toBe('plain')
  })

  it('asks only about components the engine has', () => {
    expect(PROBED.filter((name) => !(name in SCHEMAS))).toEqual([])
  })
})
