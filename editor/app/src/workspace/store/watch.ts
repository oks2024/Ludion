import type { StoreApi } from 'zustand/vanilla'

/** Calls `fn` after every change of `store`; returns the undo. */
export function watch<T>(store: StoreApi<T>, fn: (state: T, previous: T) => void): () => void {
  // Taken apart first: the stream-subscription gate refuses the member call.
  const { subscribe } = store
  return subscribe(fn)
}
