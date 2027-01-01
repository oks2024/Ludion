import type { AssetRef } from '../assets.ts'
import type { DocumentKind } from './contract.ts'

export const DOCUMENT_KINDS: readonly DocumentKind[] = []

/** The kind that opens `asset`: the highest priority, the first listed among equals. */
export function kindFor(asset: AssetRef, kinds: readonly DocumentKind[]): DocumentKind | null {
  let best: DocumentKind | null = null
  for (const kind of kinds) {
    if (!kind.opens.kinds.includes(asset.kind)) continue
    if (best === null || (kind.opens.priority ?? 0) > (best.opens.priority ?? 0)) best = kind
  }
  return best
}
