import { describe, expect, it } from 'vitest'
import { check } from './check.ts'
import { placeErrors } from './errors.ts'
import { deriveForm } from './model.ts'
import { arrange } from './rows.ts'

const number = { type: 'number', default: 0 }
const schema = (count: number) => ({
  type: 'object',
  properties: {
    ...Object.fromEntries(Array.from({ length: count }, (_, i) => [`f${i}`, number])),
    extra: { type: ['number', 'null'] },
    seen: { ...number, 'x-engine-written': true },
  },
})

describe('rows', () => {
  it('shows a small component whole', () => {
    const rows = arrange(deriveForm(schema(3), [{}]))
    expect([rows.plain.length, rows.more.length, rows.runtime.length]).toEqual([4, 0, 1])
  })

  it('puts unset optionals of a large one under More', () => {
    const rows = arrange(deriveForm(schema(9), [{}]))
    expect([rows.plain.length, rows.more.map((n) => n.pointer)]).toEqual([9, ['/extra']])
  })

  it('puts a refusal on the nearest drawn field', () => {
    const placed = placeErrors(deriveForm(schema(1), [{}]), [{ pointer: '/f0/deeper', message: 'm', help: 'h' }])
    expect([...placed.keys()]).toEqual(['/f0'])
  })
})

describe('check', () => {
  it('says what does not fit', () => {
    expect(check(schema(1), { f0: 1 })).toBeNull()
    expect(check(schema(1), { f0: 'a' })).toBe('"f0" must be a number.')
    expect(check(schema(1), { nope: 1 })).toContain('no setting called "nope"')
    expect(check({ type: 'array', items: number, minItems: 2 }, [1])).toContain('at least 2')
  })
})
