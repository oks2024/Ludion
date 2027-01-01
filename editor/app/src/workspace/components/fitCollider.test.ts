import { describe, expect, it } from 'vitest'
import { fitCollider, type FitInput } from './fitCollider.ts'
import { compose, localPose } from './pose.ts'

const fit = (components: Record<string, unknown>, more: Partial<FitInput> = {}) =>
  fitCollider({ components, pose: localPose(components.Transform), size: {}, flat: null, ...more })

describe('fitting a collider', () => {
  it('multiplies the scale into the shape, the parents included', () => {
    const pose = compose(localPose({ scale: [2, 2, 2] }), localPose({ scale: [1, 3, 1] }))
    const result = fit({ Mesh: {} }, { pose })
    expect(result.value).toEqual({ shape: { box: { half_extents: [1, 3, 1] } }, body: 'static' })
    expect(result.notes).toHaveLength(1)
  })

  it('gives a sphere its radius and a flat plane some thickness', () => {
    expect(fit({ Mesh: { shape: 'sphere' } }).value.shape).toEqual({ sphere: { radius: 0.5 } })
    expect(fit({ Mesh: { shape: 'plane' } }).value.shape).toEqual({ box: { half_extents: [0.5, 0.02, 0.5] } })
  })

  it('gives a character a standing capsule, moved up to a model that stands on its origin', () => {
    const result = fit({ Mesh: { shape: { voxel: 'a.yaml' } }, NavAgent: {} }, { size: { asset: [1, 3, 1] } })
    expect(result.value).toEqual({
      shape: { compound: { parts: [{ shape: { capsule: { half_height: 1, radius: 0.5 } }, translation: [0, 1.5, 0] }] } },
      body: 'kinematic',
    })
  })

  it('reads the middle and the size from the world box of a turned model', () => {
    const transform = { translation: [10, 0, 0], rotation: [0, 90, 0] }
    const result = fit(
      { Mesh: { shape: { asset: 'm' } }, Transform: transform },
      { size: { bounds: { min: [9, -1, -3], max: [11, 1, -1] } } },
    )
    expect(result.from).toBe('bounds')
    const part = (result.value.shape as { compound: { parts: { translation: number[] }[] } }).compound.parts[0]!
    expect(part.translation[0]).toBeCloseTo(2)
    expect(result.notes).toEqual([])
  })

  it('makes a flat box for a sprite, which needs no physics', () => {
    const result = fit({ Sprite: { size: [2, 4] } }, { flat: 'xy' })
    expect(result).toMatchObject({ solid: false, value: { shape: { aabb: { half_extents: [1, 2] } } } })
  })

  it('says so when it does not know the size', () => {
    expect(fit({}).notes[0]).toMatch(/not known/)
  })

  it('fits a sprite laid flat on the ground, and one turned a quarter', () => {
    const half = (rotation: number[], flat: 'xy' | 'xz') =>
      fit({ Sprite: { size: [2, 4] }, Transform: { rotation } }, { flat }).value.shape
    expect(half([-90, 0, 0], 'xz')).toEqual({ aabb: { half_extents: [1, 2] } })
    expect(half([0, 0, 90], 'xy')).toEqual({ aabb: { half_extents: [2, 1] } })
    expect(fit({ Sprite: {}, Transform: { rotation: [0, 0, 30] } }, { flat: 'xy' }).notes[0]).toMatch(/closest fit/)
  })

  it('gives a stretched sphere a box', () => {
    const result = fit({ Mesh: { shape: 'sphere' }, Transform: { scale: [1, 3, 1] } })
    expect(result.value.shape).toEqual({ box: { half_extents: [0.5, 1.5, 0.5] } })
    expect(result.notes.join()).toMatch(/stretched/)
  })
})
