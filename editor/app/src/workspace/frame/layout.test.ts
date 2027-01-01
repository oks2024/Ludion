import { describe, expect, it } from 'vitest'
import { DEFAULT_LAYOUT } from '../store/panels.ts'
import { fitLayout, PICTURE_MIN } from './layout.ts'

const sizes = {
  left: DEFAULT_LAYOUT.leftWidth,
  right: DEFAULT_LAYOUT.rightWidth,
  bottom: DEFAULT_LAYOUT.bottomHeight,
}
const shown = { left: false, right: false, bottom: false }

const fit = (width: number, height: number, hidden = shown, wanted = sizes) =>
  fitLayout({ width, height, sizes: wanted, hidden })

describe('fitLayout', () => {
  it('draws the stored sizes where they fit', () => {
    for (const [width, height] of [[1280, 720], [1600, 900], [3840, 2160]] as const) {
      expect(fit(width, height)).toMatchObject({ left: 248, right: 328, bottom: 236 })
    }
  })

  it('gives a hidden side no width and a hidden bottom its strip', () => {
    for (const [width, height] of [[1280, 720], [1600, 900], [3840, 2160], [900, 700]] as const) {
      expect(fit(width, height, { left: true, right: false, bottom: false }).left).toBe(0)
      expect(fit(width, height, { left: false, right: true, bottom: false }).right).toBe(0)
      expect(fit(width, height, { left: false, right: false, bottom: true }).bottom).toBe(34)
    }
  })

  it('shrinks the left, then the right, then hides the left to keep the picture', () => {
    expect(fit(1000, 900)).toMatchObject({ left: 192, right: 328 })
    expect(fit(900, 900)).toMatchObject({ left: 190, right: 230 })
    expect(fit(800, 900)).toMatchObject({ left: 0, right: 190 })
    for (const width of [900, 1000, 1280]) {
      const { left, right } = fit(width, 900)
      expect(width - left - right).toBeGreaterThanOrEqual(PICTURE_MIN.width)
    }
    expect(sizes).toEqual({ left: 248, right: 328, bottom: 236 })
  })

  it('holds the bottom to 70 % of the height and to what leaves the picture its height', () => {
    const tall = { ...sizes, bottom: 600 }
    expect(fit(1600, 2160, shown, tall).bottom).toBe(600)
    expect(fit(1600, 720, shown, tall).bottom).toBe(720 - 44 - 34 - 240)
    expect(fit(900, 400, shown, tall).bottom).toBe(90)
  })
})
