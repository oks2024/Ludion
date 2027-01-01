// What the window shows of the run: a pause within Play is not Edit. Pure.

import type { EditorMode } from '../store/types.ts'

export interface ShownRun {
  readonly mode: EditorMode
  readonly paused: boolean
}

/**
 * `label` says only whether the engine runs (`play`) or stands (`edit`); `held`, whether the window
 * is still in Play while it stands.
 */
export function shownRun(label: EditorMode, held: boolean): ShownRun {
  if (label === 'play') return { mode: 'play', paused: false }
  return held ? { mode: 'play', paused: true } : { mode: 'edit', paused: false }
}
