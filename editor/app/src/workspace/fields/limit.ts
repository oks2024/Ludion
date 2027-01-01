import type { NumberInfo } from './model.ts'

/** `n` held within the limits the schema sets; an exclusive minimum is left to validation. */
export function limit(info: NumberInfo, n: number): number {
  if (!info.exclusiveMin && info.hardMin !== null && n < info.hardMin) return info.hardMin
  return info.hardMax !== null && n > info.hardMax ? info.hardMax : n
}
