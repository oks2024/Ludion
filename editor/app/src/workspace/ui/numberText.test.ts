import { describe, expect, it } from 'vitest'
import { formatNumber, parseNumber, stepValue } from './numberText.ts'

describe('number text', () => {
  it('shows at most four decimals', () => {
    expect(formatNumber(0.123456)).toBe('0.1235')
    expect(formatNumber(2)).toBe('2')
    expect(formatNumber(-0.00001)).toBe('0')
  })

  it('reads a comma and a unit, and refuses junk', () => {
    expect(parseNumber(' 1,5 ')).toBe(1.5)
    expect(parseNumber('3 m', 'm')).toBe(3)
    expect(parseNumber('')).toBeNull()
    expect(parseNumber('2m')).toBeNull()
    expect(parseNumber('Infinity')).toBeNull()
  })

  it('steps without binary noise, and leaves an unmoved value alone', () => {
    expect(stepValue(0.2, 1, 0.1)).toBe(0.3)
    expect(stepValue(0.1234567890123456, 0, 0.1)).toBe(0.1234567890123456)
  })
})
