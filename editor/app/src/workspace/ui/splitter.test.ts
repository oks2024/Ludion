import { describe, expect, it } from 'vitest'
import { draggedSize, keyedSize } from './splitter.ts'

const limits = { min: 200, max: 400 }

describe('splitter', () => {
  it('stays inside its limits in both directions', () => {
    expect(draggedSize(248, 500, false, limits)).toBe(400)
    expect(draggedSize(248, -500, false, limits)).toBe(200)
    expect(draggedSize(328, -20, true, limits)).toBe(348)
  })

  it('moves by arrows along its own axis only', () => {
    expect(keyedSize('ArrowRight', false, 248, 'vertical', false, limits)).toBe(256)
    expect(keyedSize('ArrowLeft', true, 248, 'vertical', true, limits)).toBe(288)
    expect(keyedSize('ArrowUp', false, 236, 'horizontal', true, limits)).toBe(244)
    expect(keyedSize('ArrowUp', false, 248, 'vertical', false, limits)).toBeNull()
    expect(keyedSize('Home', false, 248, 'vertical', false, limits)).toBe(200)
    expect(keyedSize('End', false, 248, 'vertical', false, limits)).toBe(400)
  })
})
