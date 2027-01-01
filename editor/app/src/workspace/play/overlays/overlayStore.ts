// Which overlays the person wants, per project folder, and what the engine says about them. A matter
// of the view alone: nothing here reaches the scene.

import { useStore } from 'zustand'
import { createStore } from 'zustand/vanilla'
import { parseWire, stringifyWire } from '../../../protocol/wireJson.ts'
import { readStored, writeStored } from '../../store/storage.ts'
import { DEFAULT_CHOICE, OVERLAYS, type Choice, type OverlayId } from './overlays.ts'

export interface EngineOverlays {
  /** The engine's set of drawn categories; null before its first reply. */
  readonly enabled: readonly string[] | null
  readonly known: readonly string[] | null
  readonly drawn: readonly string[] | null
}

export interface OverlayState extends EngineOverlays {
  readonly project: string
  /** The person's choice, the only thing kept in storage. */
  readonly wanted: Choice
  /** Clicks the engine has not answered. */
  readonly pending: Partial<Choice>
  /** Takes up the choice kept for `project`. */
  open(project: string): void
  setChoice(id: OverlayId, on: boolean): void
  /** Drops the clicks that were answered, unless a newer one took their place. */
  settle(answered: Partial<Choice>): void
  setEngine(engine: EngineOverlays): void
}

const keyOf = (project: string): string => `ludion.overlays:${project}`

function readChoice(project: string): Choice {
  const text = readStored(keyOf(project))
  if (text === null) return DEFAULT_CHOICE
  try {
    const value = parseWire(text) as Partial<Record<OverlayId, unknown>> | null
    const choice = { ...DEFAULT_CHOICE }
    for (const { id } of OVERLAYS) {
      const stored = value?.[id]
      if (typeof stored === 'boolean') choice[id] = stored
    }
    return choice
  } catch {
    return DEFAULT_CHOICE
  }
}

export function createOverlayStore() {
  return createStore<OverlayState>()((set, get) => ({
    project: '',
    wanted: readChoice(''),
    pending: {},
    enabled: null,
    known: null,
    drawn: null,
    open: (project) => {
      if (project === get().project) return
      set({ project, wanted: readChoice(project), pending: {} })
    },
    setChoice: (id, on) => {
      const { project, wanted, pending } = get()
      const next = { ...wanted, [id]: on }
      writeStored(keyOf(project), stringifyWire(next))
      set({ wanted: next, pending: { ...pending, [id]: on } })
    },
    settle: (answered) => {
      const { pending } = get()
      const left = { ...pending }
      for (const { id } of OVERLAYS) {
        if (left[id] === answered[id]) delete left[id]
      }
      if (Object.keys(left).length !== Object.keys(pending).length) set({ pending: left })
    },
    setEngine: ({ enabled, known, drawn }) => set({ enabled, known, drawn }),
  }))
}

export type OverlayStore = ReturnType<typeof createOverlayStore>

export const overlayStore = createOverlayStore()

export function useOverlays<T>(selector: (state: OverlayState) => T): T {
  return useStore(overlayStore, selector)
}
