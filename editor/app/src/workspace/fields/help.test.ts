import { describe, expect, it } from 'vitest'
import { helpFor } from './help.ts'

describe('help', () => {
  it('drops what only a programmer reads', () => {
    expect(helpFor('The `color` of it (default white), see [`Rim`]. Omitted from the saved text.')).toBe('The colour of it.')
    expect(helpFor('Strictly positive and non-finite is refused (`L2106`).')).toBe('Strictly positive and non-finite is refused.')
  })

  it('drops sentences a designer cannot read', () => {
    for (const text of [
      '0.0 is render-identical by construction.',
      'The entity it follows.',
      'Read by the component.',
      'Speed is trauma^exponent.',
      'Both.',
    ]) {
      expect(helpFor(text)).toBeNull()
    }
    expect(helpFor('The far plane is the range..')).toBe('The far plane is the range.')
  })
})
