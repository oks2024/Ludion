import { describe, expect, it } from 'vitest'
import { gridColumns, nextCard, nextRow } from './listKeys.ts'

describe('nextRow', () => {
  it('stops at both ends', () => {
    expect(nextRow('ArrowDown', -1, 5, 3)).toBe(0)
    expect(nextRow('ArrowUp', 0, 5, 3)).toBe(0)
    expect(nextRow('PageDown', 3, 5, 3)).toBe(4)
    expect(nextRow('End', 0, 5, 3)).toBe(4)
    expect(nextRow('a', 0, 5, 3)).toBeNull()
    expect(nextRow('ArrowDown', -1, 0, 3)).toBeNull()
  })
})

describe('cards', () => {
  it('fits columns into the width', () => {
    expect(gridColumns(0, 92, 6)).toBe(1)
    expect(gridColumns(190, 92, 6)).toBe(2)
    expect(gridColumns(189, 92, 6)).toBe(1)
  })

  it('moves by row and by card, into a short last row', () => {
    expect(nextCard('ArrowDown', 1, 10, 4, 2)).toBe(5)
    expect(nextCard('ArrowDown', 7, 10, 4, 2)).toBe(9)
    expect(nextCard('ArrowDown', 9, 10, 4, 2)).toBe(9)
    expect(nextCard('ArrowUp', 1, 10, 4, 2)).toBe(1)
    expect(nextCard('ArrowRight', 3, 10, 4, 2)).toBe(4)
  })
})
