// The one transport of the window: the shell installs it, commands and controls use it.

import type { AppState } from '../store/appState.ts'
import type { SessionStore } from '../store/session.ts'
import type { Transport } from './transport.ts'

let installed: Transport | null = null

/** Returns the undo, which puts back what was installed before. */
export function installTransport(next: Transport): () => void {
  const previous = installed
  installed = next
  return () => {
    installed = previous
  }
}

export function transport(): Transport {
  if (installed === null) {
    throw new Error('No transport is installed: call installTransport() first.')
  }
  return installed
}

/** Connected and in Play, paused or not. The mode reads 'play' before any connection. */
export const selectInPlay = (s: SessionStore): boolean =>
  s.connection === 'connected' && s.mode === 'play'

/** Whether there is a Play for Stop to end. */
export const selectCanStop = (s: SessionStore): boolean =>
  selectInPlay(s) || (s.connection === 'connected' && s.playHeld)

export const playing = (s: AppState): boolean => selectInPlay(s.session)
