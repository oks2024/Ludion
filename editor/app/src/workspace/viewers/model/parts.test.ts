import { describe, expect, it } from 'vitest'
import { indexedParts, partLabel } from './parts.ts'

describe('partLabel', () => {
  it('reads separators as spaces and a last l or r as a side', () => {
    expect(partLabel('upper-arm-l')).toBe('upper arm, left')
    expect(partLabel('lower_leg_r')).toBe('lower leg, right')
    expect(partLabel('head')).toBe('head')
    expect(partLabel('l')).toBe('l')
    expect(partLabel('Part_2')).toBe('Part 2')
  })
})

describe('indexedParts', () => {
  const part = (name: string, parent: number | null) => ({ name, parent, draws: true })

  it('lists depth first and makes a root of a lost or looping parent', () => {
    const parts = indexedParts([
      part('a', null),
      part('b', null),
      part('a1', 0),
      part('a11', 2),
      part('lost', 12),
      part('x', 6),
      part('y', 5),
    ])
    expect(parts.map((p) => [p.name, p.depth])).toEqual([
      ['a', 0],
      ['a1', 1],
      ['a11', 2],
      ['b', 0],
      ['lost', 0],
      ['x', 0],
      ['y', 0],
    ])
  })
})
