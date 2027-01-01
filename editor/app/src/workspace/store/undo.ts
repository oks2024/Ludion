// The scene's undo history. Takes over from App.tsx: `historyRef bumpHistory`.

import { useStore } from 'zustand'
import { createStore } from 'zustand/vanilla'
import { UndoHistory, type HistoryCopy, type UndoEntry } from '../../editor/undo'
import { patched } from './patch.ts'
import type { EntityId } from './types.ts'
import { labelOf } from './undoLabel.ts'

export interface UndoMirror {
  readonly canUndo: boolean
  readonly canRedo: boolean
  readonly undoLabel: string
  readonly redoLabel: string
}

export interface UndoStore extends UndoMirror {
  /** Held, not copied into state: it changes in place, and `sync` mirrors it. */
  readonly history: UndoHistory
  push(entry: UndoEntry): void
  pushGroup(entries: UndoEntry[]): void
  clear(): void
  capture(): HistoryCopy
  put(copy: HistoryCopy): void
  remap(from: EntityId, to: EntityId): void
  /** After a step ran on the history. */
  sync(): void
}

function mirrorOf(history: UndoHistory): UndoMirror {
  const { undo, redo } = history.capture()
  return {
    canUndo: history.canUndo,
    canRedo: history.canRedo,
    undoLabel: labelOf(undo.at(-1) ?? []),
    redoLabel: labelOf(redo.at(-1) ?? []),
  }
}

export function createUndoStore(history = new UndoHistory()) {
  return createStore<UndoStore>()((set) => {
    const sync = () => set((state) => patched<UndoStore>(state, mirrorOf(history)))
    const after = (change: () => void) => {
      change()
      sync()
    }
    return {
      ...mirrorOf(history),
      history,
      push: (entry) => after(() => history.push(entry)),
      pushGroup: (entries) => after(() => history.pushGroup(entries)),
      clear: () => after(() => history.clear()),
      capture: () => history.capture(),
      put: (copy) => after(() => history.put(copy)),
      remap: (from, to) => after(() => history.remap(from, to)),
      sync,
    }
  })
}

export const undoStore = createUndoStore()

export function useUndo<T>(selector: (state: UndoStore) => T): T {
  return useStore(undoStore, selector)
}
