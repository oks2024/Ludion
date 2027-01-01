import { describe, expect, it } from 'vitest'
import { parseHex } from './color.ts'

describe('parseHex', () => {
  it('normalises short and bare forms, and refuses the rest', () => {
    expect(parseHex('754D2B')).toBe('#754d2b')
    expect(parseHex(' #abc ')).toBe('#aabbcc')
    expect(parseHex('#12345')).toBeNull()
    expect(parseHex('red')).toBeNull()
  })
})
