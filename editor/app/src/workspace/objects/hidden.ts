// The objects hidden in the editor's picture. Not an edit: no undo, no unsaved mark.

import { useStore } from 'zustand'
import { createStore } from 'zustand/vanilla'
import { displayName, entityKey, type HierarchyRow } from '../../editor/hierarchy'
import { toDiagnostic } from '../../viewer/diagnostic'
import { services } from '../services.ts'
import { sceneStore } from '../store/scene.ts'
import type { EntityId } from '../store/types.ts'
import { watch } from '../store/watch.ts'

/** Takes the whole list of hidden objects and answers what is hidden now. */
export type SendHidden = (ids: readonly EntityId[]) => Promise<readonly EntityId[]>

export interface HiddenState {
  readonly ids: readonly EntityId[]
  readonly keys: ReadonlySet<string>
  /** Null: the engine cannot hide, and nothing about hiding shows. */
  readonly send: SendHidden | null
}

const NONE = { ids: [] as readonly EntityId[], keys: new Set<string>() as ReadonlySet<string> }

export const hiddenStore = createStore<HiddenState>()(() => ({ ...NONE, send: null }))

export function useHidden<T>(selector: (state: HiddenState) => T): T {
  return useStore(hiddenStore, selector)
}

const held = (ids: readonly EntityId[]) => ({ ids, keys: new Set(ids.map(entityKey)) })

async function ask(ids: readonly EntityId[]): Promise<void> {
  const { send } = hiddenStore.getState()
  if (send === null) return
  const { epoch } = sceneStore.getState()
  try {
    const reply = await send(ids)
    if (sceneStore.getState().epoch === epoch) hiddenStore.setState(held(reply))
  } catch (error) {
    services().report(toDiagnostic(error))
  }
}

export function hide(ids: readonly EntityId[]): Promise<void> {
  const state = hiddenStore.getState()
  return ask([...state.ids, ...ids.filter((id) => !state.keys.has(entityKey(id)))])
}

export function show(ids: readonly EntityId[]): Promise<void> {
  const shown = new Set(ids.map(entityKey))
  return ask(hiddenStore.getState().ids.filter((id) => !shown.has(entityKey(id))))
}

export function showAll(): Promise<void> {
  return ask([])
}

/** A respawned object stays hidden under its new id. */
export function remapHidden(from: EntityId, to: EntityId): void {
  const { ids, keys } = hiddenStore.getState()
  if (!keys.has(entityKey(from))) return
  hiddenStore.setState(held(ids.map((id) => (entityKey(id) === entityKey(from) ? to : id))))
}

watch(sceneStore, (state, previous) => {
  if (state.epoch !== previous.epoch) hiddenStore.setState(NONE)
})

/** Every greyed row: `null` for one hidden itself, else the name of the parent that hides it. */
export function hiddenRows(
  rows: readonly HierarchyRow[],
  keys: ReadonlySet<string>,
): ReadonlyMap<string, string | null> {
  const out = new Map<string, string | null>()
  if (keys.size === 0) return out
  const byKey = new Map(rows.map((r) => [entityKey(r.entity), r]))
  for (const row of rows) {
    const key = entityKey(row.entity)
    const seen = new Set<string>()
    for (let at: HierarchyRow | undefined = row; at !== undefined; ) {
      const here = entityKey(at.entity)
      if (seen.has(here)) break
      seen.add(here)
      if (keys.has(here)) {
        out.set(key, here === key ? null : displayName(at))
        break
      }
      at = at.parent === null ? undefined : byKey.get(entityKey(at.parent))
    }
  }
  return out
}
