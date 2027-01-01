// Component colours are linear light; the picker and its hex box work in sRGB. The evidence is the
// engine's own decoder (`ludion_core::color`: "Documents spell a colour as #rrggbb (sRGB bytes);
// the engine works in linear light") and the field docs, which say "linear RGB(A)".

import { quantize } from '../../viewer/slider.ts'

const decode = (v: number): number => (v <= 0.04045 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4)
const encode = (v: number): number => (v <= 0.0031308 ? v * 12.92 : 1.055 * v ** (1 / 2.4) - 0.055)
const byte = (v: number): string =>
  Math.round(Math.min(1, Math.max(0, v)) * 255).toString(16).padStart(2, '0')

export interface Colour {
  /** `#rrggbb`, the colour at brightness 1. */
  readonly hex: string
  /** 1 or more: how far the colour is brighter than white (HDR). */
  readonly intensity: number
  /** `null` for a colour without an alpha. */
  readonly alpha: number | null
}

/** `held` keeps a brightness that the value alone no longer shows: a dim colour picked at
 *  brightness 4 must not read as brightness 1 on the next pick. */
export function splitColour(value: readonly number[], held?: number): Colour {
  const [r = 0, g = 0, b = 0] = value
  const intensity = held ?? Math.max(1, r, g, b)
  return {
    hex: `#${[r, g, b].map((c) => byte(encode(Math.max(0, c) / intensity))).join('')}`,
    intensity,
    alpha: value.length > 3 ? value[3] : null,
  }
}

/** The linear value of `colour`. A part of `previous` that did not change keeps its exact number. */
export function joinColour(colour: Colour, previous?: readonly number[], held?: number): number[] | null {
  const match = /^#?([0-9a-f]{6})$/i.exec(colour.hex.trim())
  if (match === null) return null
  const hex = `#${match[1].toLowerCase()}`
  const was = previous === undefined ? null : splitColour(previous, held)
  const keep = was !== null && was.hex === hex && was.intensity === colour.intensity
  const rgb = keep
    ? previous!.slice(0, 3)
    : [0, 2, 4].map((i) => {
        const linear = decode(Number.parseInt(match[1].slice(i, i + 2), 16) / 255)
        return colour.intensity === 1 ? quantize(linear) : quantize(linear * colour.intensity, 4)
      })
  return colour.alpha === null ? [...rgb] : [...rgb, colour.alpha]
}
