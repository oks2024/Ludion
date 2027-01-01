// Where the pickers read the project's files from.

import type { AssetRef } from '../assets.ts'

export interface AssetList {
  readonly assets: readonly AssetRef[]
  /** False while the project is still being read: the list is asked for again. */
  readonly complete: boolean
}

export type Thumbnail =
  | { readonly state: 'ready'; readonly url: string }
  | { readonly state: 'pending' }
  | { readonly state: 'none'; readonly reason?: string }

export interface AssetChange {
  /** Files that were added, changed or removed. */
  readonly files: readonly string[]
  /** Files whose picture is now ready. */
  readonly thumbnails: readonly string[]
  /** Too much changed to list. */
  readonly all: boolean
}

export interface AssetSource {
  list(kinds: readonly string[]): Promise<AssetList>
  thumbnail(file: string): Promise<Thumbnail>
  watch(listener: (change: AssetChange) => void): () => void
}
