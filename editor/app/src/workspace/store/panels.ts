// The window's layout, remembered per project. Takes over nothing from App.tsx.

import { useStore } from 'zustand'
import { createStore } from 'zustand/vanilla'
import { parseWire, stringifyWire } from '../../protocol/wireJson'
import { patched } from './patch.ts'
import { readStored, writeStored } from './storage.ts'

export type PanelSide = 'left' | 'right' | 'bottom'

export const PANEL_LIMITS: Record<PanelSide, { min: number; max: number; initial: number }> = {
  left: { min: 190, max: 620, initial: 248 },
  right: { min: 190, max: 620, initial: 328 },
  bottom: { min: 90, max: 600, initial: 236 },
}

export interface PanelLayout {
  readonly leftWidth: number
  readonly rightWidth: number
  readonly bottomHeight: number
  readonly leftHidden: boolean
  readonly rightHidden: boolean
  readonly bottomHidden: boolean
  /** An id the registry does not know is kept; the shell shows the first panel instead. */
  readonly bottomPanel: string | null
  readonly rightTab: string | null
}

export const DEFAULT_LAYOUT: PanelLayout = {
  leftWidth: PANEL_LIMITS.left.initial,
  rightWidth: PANEL_LIMITS.right.initial,
  bottomHeight: PANEL_LIMITS.bottom.initial,
  leftHidden: false,
  rightHidden: false,
  bottomHidden: false,
  bottomPanel: null,
  rightTab: null,
}

const SIZE_KEY = { left: 'leftWidth', right: 'rightWidth', bottom: 'bottomHeight' } as const
const HIDDEN_KEY = { left: 'leftHidden', right: 'rightHidden', bottom: 'bottomHidden' } as const

export const panelsKey = (projectDir: string): string => `ludion.editor.panels.${projectDir}`

/** The layout in `raw`; each field that is missing or not usable takes its default. */
export function parsePanels(raw: string | null): PanelLayout {
  let value: unknown = null
  try {
    value = raw === null ? null : parseWire(raw)
  } catch {
    // Broken text is no layout.
  }
  const stored = (typeof value === 'object' && value !== null ? value : {}) as Record<string, unknown>
  const size = (side: PanelSide): number => {
    const n = stored[SIZE_KEY[side]]
    const { min, max, initial } = PANEL_LIMITS[side]
    return typeof n === 'number' && n >= min && n <= max ? n : initial
  }
  const hidden = (side: PanelSide): boolean => stored[HIDDEN_KEY[side]] === true
  const text = (key: 'bottomPanel' | 'rightTab'): string | null => {
    const v = stored[key]
    return typeof v === 'string' ? v : null
  }
  return {
    leftWidth: size('left'),
    rightWidth: size('right'),
    bottomHeight: size('bottom'),
    leftHidden: hidden('left'),
    rightHidden: hidden('right'),
    bottomHidden: hidden('bottom'),
    bottomPanel: text('bottomPanel'),
    rightTab: text('rightTab'),
  }
}

export interface PanelsStore extends PanelLayout {
  /** `''` until a project is open: nothing is written then. */
  readonly projectDir: string
  open(projectDir: string): void
  resize(side: PanelSide, size: number): void
  toggle(side: PanelSide): void
  setBottomPanel(id: string | null): void
  setRightTab(id: string | null): void
}

export function createPanelsStore() {
  return createStore<PanelsStore>()((set, get) => {
    const change = (patch: Partial<PanelLayout>) => {
      const before = get()
      set((state) => patched<PanelsStore>(state, patch))
      const state = get()
      if (state === before || state.projectDir === '') return
      const layout = Object.fromEntries(
        (Object.keys(DEFAULT_LAYOUT) as (keyof PanelLayout)[]).map((key) => [key, state[key]]),
      )
      writeStored(panelsKey(state.projectDir), stringifyWire(layout))
    }
    return {
      ...DEFAULT_LAYOUT,
      projectDir: '',
      open: (projectDir) =>
        set({
          ...parsePanels(projectDir === '' ? null : readStored(panelsKey(projectDir))),
          projectDir,
        }),
      resize: (side, size) => {
        const { min, max } = PANEL_LIMITS[side]
        if (!Number.isNaN(size)) change({ [SIZE_KEY[side]]: Math.min(max, Math.max(min, size)) })
      },
      toggle: (side) => change({ [HIDDEN_KEY[side]]: !get()[HIDDEN_KEY[side]] }),
      setBottomPanel: (bottomPanel) => change({ bottomPanel }),
      setRightTab: (rightTab) => change({ rightTab }),
    }
  })
}

export const panelsStore = createPanelsStore()

export function usePanels<T>(selector: (state: PanelsStore) => T): T {
  return useStore(panelsStore, selector)
}
