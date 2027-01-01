import { clamp } from './numberText.ts'

export interface SplitterLimits {
  min: number
  max: number
}

/** `invert` is for a panel right of or below the bar, which grows as the bar moves back. */
export function draggedSize(
  start: number,
  delta: number,
  invert: boolean,
  { min, max }: SplitterLimits,
): number {
  return Math.round(clamp(start + (invert ? -delta : delta), min, max))
}

const STEP = 8
const BIG_STEP = 40

/** The size an arrow, Home or End key asks for; `null` for any other key. */
export function keyedSize(
  key: string,
  shift: boolean,
  size: number,
  orientation: 'vertical' | 'horizontal',
  invert: boolean,
  limits: SplitterLimits,
): number | null {
  if (key === 'Home') return limits.min
  if (key === 'End') return limits.max
  const [back, forward] =
    orientation === 'vertical' ? ['ArrowLeft', 'ArrowRight'] : ['ArrowUp', 'ArrowDown']
  if (key !== back && key !== forward) return null
  const delta = (key === forward ? 1 : -1) * (shift ? BIG_STEP : STEP)
  return draggedSize(size, delta, invert, limits)
}
