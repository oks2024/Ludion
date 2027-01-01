import { describe, expect, it } from 'vitest'
import { shownRun } from './runState.ts'

describe('shownRun', () => {
  it.each([
    ['play', false, 'play', false],
    ['play', true, 'play', false],
    ['edit', true, 'play', true],
    ['edit', false, 'edit', false],
  ] as const)('label %s, held %s shows %s, paused %s', (label, held, mode, paused) => {
    expect(shownRun(label, held)).toEqual({ mode, paused })
  })
})
