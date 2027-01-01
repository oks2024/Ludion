import { describe, expect, it } from 'vitest'
import { kindLabel } from './assets.ts'

describe('kindLabel', () => {
  it('names a kind in plain English', () => {
    expect(kindLabel('voxel')).toBe('Voxel model')
    expect(kindLabel('sprite')).toBe('Sprite')
    expect(kindLabel('something-a-game-added')).toBe('File')
  })
})
