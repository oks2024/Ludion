import { describe, expect, it } from 'vitest'
import { buildViewProj } from '../../editor/gizmo/camera.ts'
import type { OverlayLayout } from '../../viewer/picking.ts'
import { positionAt, tagPlace, type RelativeBox } from './tagPlace.ts'

const layout: OverlayLayout = { offsetX: 20, offsetY: 10, cssWidth: 800, cssHeight: 400, engineWidth: 1600, engineHeight: 800 }
const kit = buildViewProj(
  { translation: [0, 0, 10], rotation: [0, 0, 0], scale: [1, 1, 1] },
  { projection: { kind: 'orthographic', height: 10 }, near: 0.1, far: 100 },
  { width: 1600, height: 800 },
)
const box: RelativeBox = { min: [-0.5, -1, -0.5], max: [0.5, 1, 0.5] }
const tag = { width: 128, height: 40 }

describe('positionAt', () => {
  const samples = [
    { frame: 6, position: [1, 0, 0] as const },
    { frame: 12, position: [4, 0, 0] as const },
  ]

  it('lies between the samples around the frame, and waits for a later one', () => {
    expect(positionAt(samples, 8)).toEqual([2, 0, 0])
    expect(positionAt(samples, 12)).toEqual([4, 0, 0])
    expect(positionAt(samples, 13)).toBeNull()
    expect(positionAt(samples, 2)).toEqual([1, 0, 0])
  })
})

describe('tagPlace', () => {
  it('stands right of the box, at its top', () => {
    const place = tagPlace([0, 0, 0], box, kit, layout, tag)!
    expect(place.box).toEqual({ x: 400, y: 170, w: 40, h: 80 })
    expect([place.x, place.y]).toEqual([450, 170])
  })

  it('goes left when the picture ends on the right', () => {
    const place = tagPlace([9, 0, 0], box, kit, layout, tag)!
    expect(place.x).toBe(place.box!.x - 10 - 128)
  })

  it('has no place outside the picture or behind the camera', () => {
    expect(tagPlace([50, 0, 0], box, kit, layout, tag)).toBeNull()
    const ahead = buildViewProj(
      { translation: [0, 0, 10], rotation: [0, 0, 0], scale: [1, 1, 1] },
      { projection: { kind: 'perspective', fovYDeg: 60 }, near: 0.1, far: 100 },
      { width: 1600, height: 800 },
    )
    expect(tagPlace([0, 0, 20], box, ahead, layout, tag)).toBeNull()
  })

  it('stands at the projected position of an object without a box', () => {
    expect(tagPlace([0, 0, 0], null, kit, layout, tag)).toEqual({ x: 430, y: 210, box: null })
  })
})
