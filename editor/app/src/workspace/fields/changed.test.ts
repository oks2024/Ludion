import { describe, expect, it } from 'vitest'
import { resetComponent, resetEdit } from './changed.ts'
import { deriveForm } from './model.ts'

const vector = { type: 'array', items: { type: 'number' }, minItems: 3, maxItems: 3, default: [0, 0, 0] }
const SCHEMA = {
  type: 'object',
  properties: { at: vector, speed: { type: 'number', default: 1 }, note: { type: ['string', 'null'] } },
}
const form = (...values: unknown[]) => deriveForm(SCHEMA, values)

describe('changed and reset', () => {
  it('counts a missing key as the default', () => {
    expect(form({})[1]).toMatchObject({ changed: false, value: 1 })
    expect(form({ speed: 2 })[1].changed).toBe(true)
  })

  it('removes the key by writing its object without it', () => {
    const values = [{ speed: 2, at: [1, 0, 0] }]
    expect(resetEdit(form(...values)[1], values)).toEqual({ pointer: '', value: { at: [1, 0, 0] } })
  })

  it('leaves each object its other values', () => {
    const values = [{ speed: 2, at: [1, 0, 0] }, { speed: 3 }]
    expect(resetEdit(form(...values)[1], values)).toEqual({ pointer: '', values: [{ at: [1, 0, 0] }, {}] })
  })

  it('resets a component to its defaults', () => {
    expect(resetComponent(SCHEMA, [{ speed: 4 }])).toEqual({ pointer: '', value: { at: [0, 0, 0], speed: 1 } })
  })
})
