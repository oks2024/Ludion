import { describe, expect, it } from 'vitest'
import { labelFor } from './labels.ts'

describe('labels', () => {
  it('names fields plainly', () => {
    expect(labelFor('max_speed')).toBe('Max speed')
    expect(labelFor('turn_rate_deg')).toBe('Turn rate')
    expect(labelFor('half_extents')).toBe('Half size')
    expect(labelFor('a', 'Joint')).toBe('First body')
  })
})
