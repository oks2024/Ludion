// The file the Assets panel is asked to show, by a part that is not the panel.

import { createStore } from 'zustand/vanilla'

export const revealStore = createStore<{ file: string | null }>()(() => ({ file: null }))
