// The files last chosen, per kind.

import { readStored, writeStored } from '../store/storage.ts'

const LIMIT = 12
const key = (kind: string) => `ludion.picker.recent.${kind}`

export function readRecents(kinds: readonly string[]): string[] {
  return kinds.flatMap((kind) => readStored(key(kind))?.split('\n') ?? [])
}

export function addRecent(kind: string, file: string): void {
  const next = [file, ...readRecents([kind]).filter((other) => other !== file)]
  writeStored(key(kind), next.slice(0, LIMIT).join('\n'))
}
