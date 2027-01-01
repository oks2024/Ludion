// What Play shows beyond the session's mode. Read it through the selectors only.

import { useStore } from 'zustand'
import { createStore } from 'zustand/vanilla'
import { patched } from '../store/patch.ts'

export const SPEEDS = [0.1, 0.25, 0.5, 1, 2] as const

export type Speed = (typeof SPEEDS)[number]

export const speedLabel = (speed: number): string => `${speed}x`

export interface PlayData {
  readonly paused: boolean
  /** A step is not answered yet. */
  readonly stepping: boolean
  /** The chosen speed, kept for the session whether or not the game plays. */
  readonly speed: Speed
  /** The chosen speed is the one to name: false in a Play that is not ours. */
  readonly speedApplies: boolean
  /** The scene from before Play is held, so that Stop can go back to it. */
  readonly held: boolean
}

export interface PlayStore extends PlayData {
  set(patch: Partial<PlayData>): void
}

export function createPlayStore() {
  return createStore<PlayStore>()((set) => ({
    paused: false,
    stepping: false,
    speed: 1,
    speedApplies: true,
    held: false,
    set: (patch) => set((state) => patched<PlayStore>(state, patch)),
  }))
}

export const playStore = createPlayStore()

export function usePlay<T>(selector: (state: PlayStore) => T): T {
  return useStore(playStore, selector)
}

export const selectPaused = (s: PlayStore): boolean => s.paused
export const selectStepping = (s: PlayStore): boolean => s.stepping
export const selectSpeed = (s: PlayStore): Speed => s.speed
export const selectSpeedApplies = (s: PlayStore): boolean => s.speedApplies
export const selectHeld = (s: PlayStore): boolean => s.held
