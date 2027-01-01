// The selected objects, in order; the last one is the primary one. Takes over from App.tsx:
// `selection selectionRef`.

import { useStore } from 'zustand'
import { createStore } from 'zustand/vanilla'
import type { EntityId } from './types.ts'

/** What the engine's shared selection holds at most. */
export const SELECTION_LIMIT = 1024

export interface SelectionStore {
  readonly ids: readonly EntityId[]
  readonly keys: ReadonlySet<string>
  select(ids: readonly EntityId[]): void
  toggle(id: EntityId): void
  /** The added objects go to the end, so the last of them becomes the primary one. */
  add(ids: readonly EntityId[]): void
  clear(): void
  /** A respawned object keeps its place under its new id. */
  remap(from: EntityId, to: EntityId): void
}

export function entityKey({ index, generation }: EntityId): string {
  return `${index}:${generation}`
}

/** Without duplicates, and within the limit with the primary one kept. */
function held(ids: readonly EntityId[]): Pick<SelectionStore, 'ids' | 'keys'> {
  const keys = new Set<string>()
  const unique = ids.filter((id) => {
    const key = entityKey(id)
    return !keys.has(key) && keys.add(key)
  })
  const kept = unique.slice(-SELECTION_LIMIT)
  return { ids: kept, keys: kept.length === unique.length ? keys : new Set(kept.map(entityKey)) }
}

function changed(state: SelectionStore, ids: readonly EntityId[]): SelectionStore | Partial<SelectionStore> {
  const next = held(ids)
  const same =
    next.ids.length === state.ids.length &&
    next.ids.every((id, i) => entityKey(id) === entityKey(state.ids[i]!))
  return same ? state : next
}

export function createSelectionStore() {
  return createStore<SelectionStore>()((set) => ({
    ids: [],
    keys: new Set<string>(),
    select: (ids) => set((state) => changed(state, ids)),
    toggle: (id) =>
      set((state) => {
        const key = entityKey(id)
        const rest = state.ids.filter((other) => entityKey(other) !== key)
        return changed(state, state.keys.has(key) ? rest : [...rest, id])
      }),
    add: (ids) =>
      set((state) => {
        const added = new Set(ids.map(entityKey))
        return changed(state, [...state.ids.filter((id) => !added.has(entityKey(id))), ...ids])
      }),
    clear: () => set((state) => changed(state, [])),
    remap: (from, to) =>
      set((state) => {
        const key = entityKey(from)
        if (!state.keys.has(key)) return state
        return changed(state, state.ids.map((id) => (entityKey(id) === key ? to : id)))
      }),
  }))
}

export const selectionStore = createSelectionStore()

export function useSelection<T>(selector: (state: SelectionStore) => T): T {
  return useStore(selectionStore, selector)
}

/** Re-renders a row only when its own answer changes. */
export function useIsSelected(id: EntityId): boolean {
  const key = entityKey(id)
  return useSelection((state) => state.keys.has(key))
}

export const selectPrimary = (state: SelectionStore): EntityId | null => state.ids.at(-1) ?? null
