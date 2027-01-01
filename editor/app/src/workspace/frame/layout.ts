// The sizes the window's parts are drawn at: the stored ones, fitted to the window without changing
// them.

import { PANEL_LIMITS, type PanelSide } from '../store/panels.ts'

export const TITLE_HEIGHT = 44
export const TABS_HEIGHT = 34
export const STRIP_HEIGHT = 34
export const PICTURE_MIN = { width: 480, height: 240 }

export type Sizes = Record<PanelSide, number>

export interface LayoutInput {
  readonly width: number
  readonly height: number
  readonly sizes: Sizes
  readonly hidden: Record<PanelSide, boolean>
}

export interface Layout {
  /** 0: not drawn. */
  readonly left: number
  readonly right: number
  /** The strip's height when the bottom panel is hidden. */
  readonly bottom: number
  /** How far each splitter may go in this window. */
  readonly max: Sizes
}

const clamp = (n: number, min: number, max: number) => Math.min(Math.max(n, min), Math.max(min, max))

export function fitLayout({ width, height, sizes, hidden }: LayoutInput): Layout {
  const limits = PANEL_LIMITS
  let left = hidden.left ? 0 : clamp(sizes.left, limits.left.min, limits.left.max)
  let right = hidden.right ? 0 : clamp(sizes.right, limits.right.min, limits.right.max)

  // What the sides need too much of comes off the left first, then off the right.
  const over = () => Math.max(0, left + right + PICTURE_MIN.width - width)
  if (left > 0) left = Math.max(limits.left.min, left - over())
  if (right > 0) right = Math.max(limits.right.min, right - over())
  if (over() > 0) left = 0

  const bottomMax = Math.min(
    limits.bottom.max,
    Math.floor(height * 0.7),
    height - TITLE_HEIGHT - TABS_HEIGHT - PICTURE_MIN.height,
  )
  const bottom = hidden.bottom ? STRIP_HEIGHT : clamp(sizes.bottom, limits.bottom.min, bottomMax)

  return {
    left,
    right,
    bottom,
    max: {
      left: clamp(width - right - PICTURE_MIN.width, limits.left.min, limits.left.max),
      right: clamp(width - left - PICTURE_MIN.width, limits.right.min, limits.right.max),
      bottom: Math.max(limits.bottom.min, bottomMax),
    },
  }
}
