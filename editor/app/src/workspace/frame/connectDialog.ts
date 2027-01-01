import { useStore } from 'zustand'
import { createStore } from 'zustand/vanilla'

export const connectDialogStore = createStore<{ open: boolean }>()(() => ({ open: false }))

export const useConnectDialog = (): boolean => useStore(connectDialogStore, (s) => s.open)
