// The command palette: whether it is open and what ran last. Takes over nothing from App.tsx.

import { useStore } from 'zustand'
import { createStore } from 'zustand/vanilla'
import { patched } from './patch.ts'

export const RECENT_COMMANDS_CAP = 8

export interface CommandsStore {
  readonly paletteOpen: boolean
  /** Command ids, the latest first. */
  readonly recent: readonly string[]
  setPaletteOpen(open: boolean): void
  ran(id: string): void
}

export function createCommandsStore() {
  return createStore<CommandsStore>()((set) => ({
    paletteOpen: false,
    recent: [],
    setPaletteOpen: (paletteOpen) => set((state) => patched<CommandsStore>(state, { paletteOpen })),
    ran: (id) =>
      set((state) =>
        state.recent[0] === id
          ? state
          : { recent: [id, ...state.recent.filter((other) => other !== id)].slice(0, RECENT_COMMANDS_CAP) },
      ),
  }))
}

export const commandsStore = createCommandsStore()

export function useCommands<T>(selector: (state: CommandsStore) => T): T {
  return useStore(commandsStore, selector)
}
