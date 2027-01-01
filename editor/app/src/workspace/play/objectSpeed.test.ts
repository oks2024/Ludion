import { describe, expect, it } from 'vitest'
import { createSpeed, tagDetail } from './objectSpeed.ts'

describe('createSpeed', () => {
  it('takes the median of the last readings, per game tick', () => {
    const meter = createSpeed()
    expect(meter.reading('a', [0, 0, 0], 0)).toBeNull()
    expect(meter.reading('a', [0.16, 0, 0], 6)).toBeCloseTo(1.6)
    meter.reading('a', [0.32, 0, 0], 12)
    expect(meter.reading('a', [9, 0, 0], 18)).toBeCloseTo(1.6)
  })

  it('keeps the value through a pause and starts over for another object', () => {
    const meter = createSpeed()
    meter.reading('a', [0, 0, 0], 0)
    meter.reading('a', [0, 0, 0.1], 6)
    expect(meter.reading('a', [0, 0, 0.1], 6)).toBeCloseTo(1)
    expect(meter.reading('b', [5, 0, 0], 12)).toBeNull()
  })
})

describe('tagDetail', () => {
  it('says the clip and the speed', () => {
    expect(tagDetail('walk', 1.6)).toBe('walk, 1.6 m/s')
    expect(tagDetail(null, 1.6)).toBe('1.6 m/s')
    expect(tagDetail(null, 0.01)).toBe('not moving')
    expect(tagDetail('idle', 0)).toBe('idle')
    expect(tagDetail(null, null)).toBe('')
  })
})
