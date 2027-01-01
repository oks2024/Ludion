import { describe, expect, it } from 'vitest'
import { editAt, editFor, mixedPointers } from './mixed.ts'
import { deriveForm } from './model.ts'

const vector = { type: 'array', items: { type: 'number' }, minItems: 3, maxItems: 3, default: [0, 0, 0] }
const SCHEMA = {
  type: 'object',
  properties: { at: vector, speed: { type: 'number', default: 1 }, note: { type: ['string', 'null'] } },
}
const form = (...values: unknown[]) => deriveForm(SCHEMA, values)

describe('several objects', () => {
  it('finds the parts that differ', () => {
    expect([...mixedPointers([{ a: [1, 2], b: 1 }, { a: [1, 3], b: 1 }])]).toEqual(['', '/a', '/a/1'])
    expect(form({ at: [1, 0, 0] }, { at: [2, 0, 0] })[0]).toMatchObject({ mixed: true, mixedAxes: [true, false, false] })
  })

  it('changes one axis only', () => {
    const values = [{ at: [1, 2, 3] }, { at: [4, 5, 6] }]
    expect(editFor(form(...values)[0], 1, 9, values)).toEqual({ pointer: '/at/1', value: 9 })
  })

  it('builds the parts an object lacks', () => {
    expect(editAt('/rim/power', 2, [{}])).toEqual({ pointer: '/rim', value: { power: 2 } })
  })
})
