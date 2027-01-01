// The loaded scene and its unsaved mark. Takes over from App.tsx: `work workRef generator sceneBase
// startFrameRef sceneEpochRef saveConflict entityCount pointer`.

import { useStore } from 'zustand'
import { createStore } from 'zustand/vanilla'
import type { SceneBase } from '../../editor/scene-base'
import type { StartFrame } from '../../shell/playedWorld'
import type { GeneratorState } from '../../shell/sceneList'
import {
  INITIAL_SESSION,
  isDirty,
  reduceSession,
  type SessionEvent,
  type SessionState,
} from '../../shell/session'
import { patched } from './patch.ts'

export interface SceneData {
  readonly work: SessionState
  readonly generator: GeneratorState
  readonly base: SceneBase | null
  readonly startFrame: StartFrame
  /** Moves when the world or the connection is replaced. */
  readonly epoch: number
  readonly conflict: boolean
  readonly entityCount: number
  readonly pointer: readonly [number, number, number] | null
}

export interface SceneStore extends SceneData {
  /** For the shell's controller only, because Play must also hear of each edit. Everybody else calls
   *  `services().markEdited()` or `services().record()`. */
  dispatch(event: SessionEvent): void
  set(patch: Partial<Omit<SceneData, 'work'>>): void
}

export function createSceneStore() {
  return createStore<SceneStore>()((set) => ({
    work: INITIAL_SESSION,
    generator: { kind: 'unknown' },
    base: null,
    startFrame: null,
    epoch: 0,
    conflict: false,
    entityCount: 0,
    pointer: null,
    dispatch: (event) =>
      set((state) => patched<SceneStore>(state, { work: reduceSession(state.work, event) })),
    set: (patch) => set((state) => patched<SceneStore>(state, patch)),
  }))
}

export const sceneStore = createSceneStore()

export function useScene<T>(selector: (state: SceneStore) => T): T {
  return useStore(sceneStore, selector)
}

export const selectDirty = (state: SceneStore): boolean => isDirty(state.work)

export function useDirty(): boolean {
  return useScene(selectDirty)
}
