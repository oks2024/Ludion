import { describe, expect, it } from 'vitest'
import { displayFor, toWrite } from './units.ts'

describe('units', () => {
  it('leaves an unedited value bit for bit', () => {
    const display = displayFor('rad')
    const value = 1.2345678901
    expect(toWrite(display.toShown(value), value, display)).toBe(value)
    expect(display.toEngine(90)).toBeCloseTo(Math.PI / 2, 6)
    expect(displayFor('ticks', 60).toShown(90)).toBe(1.5)
    expect(displayFor('ticks').suffix).toBe('ticks')
  })
})
