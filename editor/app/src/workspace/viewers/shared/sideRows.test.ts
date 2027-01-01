import { describe, expect, it } from 'vitest'
import { flatten, landOn } from './sideRows.ts'

const rows = flatten([
  { title: 'Animations', items: [{ id: 'a', name: 'a' }, { id: 'b', name: 'b' }] },
  { title: 'Frames', items: [{ id: 'c', name: 'c' }] },
  { title: 'Parts', items: [], empty: 'No parts.' },
])

describe('flatten', () => {
  it('puts a heading over each group, and a line in an empty one', () => {
    expect(rows.map((row) => row.type)).toEqual([
      'heading', 'item', 'item', 'heading', 'item', 'heading', 'empty',
    ])
    expect(flatten([{ title: 'T', items: [] }])).toHaveLength(1)
  })
})

describe('landOn', () => {
  it('steps over headings', () => {
    expect(landOn(rows, 2, 3)).toBe(4)
    expect(landOn(rows, 4, 3)).toBe(2)
  })

  it('stays when there is nothing that way', () => {
    expect(landOn(rows, 1, 0)).toBe(1)
    expect(landOn(rows, 4, 5)).toBe(4)
  })

  it('finds an item from Home and End, and from nothing selected', () => {
    expect(landOn(rows, 4, 0)).toBe(1)
    expect(landOn(rows, 1, 6)).toBe(4)
    expect(landOn(rows, -1, 0)).toBe(1)
  })

  it('takes the last item passed when nothing is onward', () => {
    expect(landOn(rows.slice(0, 3).concat(rows.slice(5)), 1, 4)).toBe(2)
  })

  it('finds nothing in a list without items', () => {
    expect(landOn(flatten([{ title: 'T', items: [] }]), -1, 0)).toBe(-1)
  })
})
