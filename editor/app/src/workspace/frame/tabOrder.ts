// The order the person dragged the tabs into, beside the documents store.

import { useStore } from 'zustand'
import { createStore } from 'zustand/vanilla'

/** `tabs` in the order of `order`; a tab the order does not name keeps its place after its
 *  neighbour. */
export function orderTabs<T extends { readonly id: string }>(
  tabs: readonly T[],
  order: readonly string[],
): readonly T[] {
  if (order.length === 0) return tabs
  const byId = new Map(tabs.map((tab) => [tab.id, tab]))
  const sorted = order.flatMap((id) => byId.get(id) ?? [])
  const known = new Set(order)
  tabs.forEach((tab, at) => {
    if (known.has(tab.id)) return
    const before = at === 0 ? -1 : sorted.indexOf(tabs[at - 1]!)
    sorted.splice(before + 1, 0, tab)
  })
  return sorted
}

/** `ids` with `id` moved to index `to`. */
export function moveId(ids: readonly string[], id: string, to: number): string[] {
  const rest = ids.filter((other) => other !== id)
  rest.splice(to, 0, id)
  return rest
}

export const tabOrderStore = createStore<{ order: readonly string[] }>()(() => ({ order: [] }))

export const useTabOrder = (): readonly string[] => useStore(tabOrderStore, (s) => s.order)
