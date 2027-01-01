// Engine values as the screen shows them, and back.

import { quantize } from '../../viewer/slider.ts'
import type { Unit } from './wire.ts'

const SUFFIX: Partial<Record<Unit, string>> = {
  m: 'm', 'm/s': 'm/s', 'm/s2': 'm/s²', deg: '°', 'deg/s': '°/s', 'deg/s2': '°/s²', s: 's', ms: 'ms',
  ticks: 'ticks', hz: 'Hz', kg: 'kg', N: 'N', 'N s': 'N·s', px: 'px', 'px/m': 'px/m', ev: 'EV',
  '1/m': '/m', '1/m3': '/m³', '1/s': '/s',
}

export interface Display {
  /** Text after the number; `''` for none. */
  readonly suffix: string
  /** A tick count may arrive as a `bigint`. */
  toShown(engine: number | bigint): number
  toEngine(shown: number): number
}

const plain = (suffix: string): Display => ({ suffix, toShown: Number, toEngine: (v) => v })

// Seven digits is what an `f32` holds.
const radians = (suffix: string): Display => ({
  suffix,
  toShown: (v) => quantize((Number(v) * 180) / Math.PI, 6),
  toEngine: (v) => quantize((v * Math.PI) / 180, 7),
})

/** How `unit` reads. `tickRate` (ticks per second), when known, turns ticks into seconds. */
export function displayFor(unit: Unit | undefined, tickRate?: number): Display {
  if (unit === 'rad') return radians('°')
  if (unit === 'rad/s') return radians('°/s')
  if (unit === 'ticks' && tickRate !== undefined && tickRate > 0) {
    return { suffix: 's', toShown: (v) => quantize(Number(v) / tickRate, 6), toEngine: (v) => Math.round(v * tickRate) }
  }
  return plain((unit !== undefined && SUFFIX[unit]) || '')
}

/** What to write when the box reads `shown` over the value `engine`: an unedited box keeps the
 *  value bit for bit. */
export function toWrite<V extends number | bigint>(shown: number, engine: V, display: Display): V | number {
  return shown === display.toShown(engine) ? engine : display.toEngine(shown)
}
