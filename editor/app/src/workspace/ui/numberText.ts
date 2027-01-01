/** At most four decimals, for show only: the stored number is never replaced by this text. */
export function formatNumber(value: number): string {
  return Number.isFinite(value) ? String(Number(value.toFixed(4))) : String(value)
}

/** Takes a comma as the decimal mark, and the field's unit typed after the number. */
export function parseNumber(text: string, unit?: string): number | null {
  let body = text.trim()
  if (unit && body.endsWith(unit)) body = body.slice(0, -unit.length).trim()
  if (!body) return null
  const value = Number(body.replace(',', '.'))
  return Number.isFinite(value) ? value : null
}

export function clamp(value: number, min = -Infinity, max = Infinity): number {
  return Math.min(max, Math.max(min, value))
}

/** `base` moved by whole steps, without the binary noise of `0.1 + 0.2`. */
export function stepValue(base: number, steps: number, step: number): number {
  return steps === 0 ? base : Number((base + steps * step).toPrecision(15))
}
