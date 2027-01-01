// What Copy took: ids of one world, named by its scene epoch.

import { createStore } from 'zustand/vanilla'
import type { EntityId } from './types.ts'

export interface Clipboard {
  readonly copied: { readonly epoch: number; readonly ids: readonly EntityId[] } | null
}

export const clipboardStore = createStore<Clipboard>()(() => ({ copied: null }))
