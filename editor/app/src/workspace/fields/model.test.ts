import { describe, expect, it } from 'vitest'
import { deriveForm, type FieldNode } from './model.ts'

const one = (field: object, value?: unknown, key = 'f'): FieldNode =>
  deriveForm({ type: 'object', properties: { [key]: field } }, [value === undefined ? {} : { [key]: value }])[0]

describe('field keys', () => {
  it('takes the unit from x-unit, else from the name, else from the words', () => {
    expect(one({ type: 'number', 'x-unit': 'm/s' }, 1, 'turn_deg').unit).toBe('m/s')
    expect(one({ type: 'number' }, 1, 'turn_deg').unit).toBe('deg')
    expect(one({ type: 'number' }, 1, 'rate_deg_s').unit).toBe('deg/s')
    expect(one({ type: 'number', description: 'An angle in degrees.' }, 1).unit).toBe('deg')
    expect(one({ type: 'number' }, 1).unit).toBeUndefined()
  })

  it('takes the asset kinds from x-asset-kind, else from the key', () => {
    const path = { type: 'string', 'x-asset-path': true }
    expect(one({ ...path, 'x-asset-kind': ['voxel'] }, 'a', 'sound')).toMatchObject({ assetKinds: ['voxel'] })
    expect(one(path, 'a', 'sound')).toMatchObject({ assetKinds: ['sound'] })
  })

  it('makes a string with a source a name, and free text text', () => {
    expect(one({ type: 'string', 'x-values': 'clips' }, 'a')).toMatchObject({ kind: 'name', source: 'clips' })
    expect(one({ type: 'string', 'x-values': 'free' }, 'a').kind).toBe('text')
  })

  it('reads headings and engine-written marks', () => {
    expect(one({ type: 'boolean', 'x-group': 'Look', 'x-engine-written': true })).toMatchObject({
      heading: 'Look',
      engineWritten: true,
    })
    expect(one({ type: 'boolean' })).toMatchObject({ heading: undefined, engineWritten: false })
  })

  it('makes a colour of x-unit color whatever its name', () => {
    const array = { type: 'array', items: { type: 'number' }, minItems: 3, maxItems: 3 }
    expect(one({ ...array, 'x-unit': 'color' }, [0, 0, 0]).kind).toBe('colour')
    expect(one(array, [0, 0, 0]).kind).toBe('vector')
    expect(one(array, [0, 0, 0], 'flash_color').kind).toBe('colour')
  })
})

describe('numbers', () => {
  it('slides over x-ui-range, else over both limits, else not at all', () => {
    expect(one({ type: 'number', minimum: 0, 'x-ui-range': [0, 8] }, 1)).toMatchObject({ range: { min: 0, max: 8 } })
    expect(one({ type: 'number', minimum: 0, maximum: 1 }, 1)).toMatchObject({ range: { min: 0, max: 1 }, step: 0.01 })
    expect(one({ type: 'number', minimum: 0 }, 1)).toMatchObject({ range: null, hardMin: 0, hardMax: null })
  })
})
