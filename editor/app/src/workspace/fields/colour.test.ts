import { describe, expect, it } from 'vitest'
import { joinColour, splitColour } from './colour.ts'

describe('colours', () => {
  it('keeps alpha and brightness through a hex edit', () => {
    const value = [4, 2, 0.5, 0.3]
    const colour = splitColour(value)
    expect(colour).toMatchObject({ intensity: 4, alpha: 0.3 })
    expect(joinColour(colour, value)).toEqual(value)
    expect(joinColour({ ...colour, hex: '#ffffff' }, value)).toEqual([4, 4, 4, 0.3])
    expect(joinColour({ ...colour, hex: 'no' }, value)).toBeNull()
  })

  it('round-trips every hex level', () => {
    for (let level = 0; level < 256; level++) {
      const hex = `#${level.toString(16).padStart(2, '0').repeat(3)}`
      expect(splitColour(joinColour({ hex, intensity: 1, alpha: null })!).hex).toBe(hex)
    }
  })
})
