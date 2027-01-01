// What fills the window's middle.

import type { StagePhase } from '../../shell/host'
import type { ConnectionState } from '../../shell/gameSession'

export interface CentreInput {
  readonly projectOpen: boolean
  readonly connection: ConnectionState
  readonly reconnecting: boolean
  readonly game: StagePhase
  /** The tab in front; `single` is the scene's. */
  readonly tab: 'none' | 'single' | 'asset'
}

export type Centre =
  /** The start screen, over the whole window below the title row. */
  | { readonly kind: 'start' }
  | { readonly kind: 'document' }
  | { readonly kind: 'empty' }
  /** The build view, with a line under it for what it does not show. */
  | { readonly kind: 'build'; readonly line: 'stopped' | 'disconnected' | null }

export function hasSession({ connection, reconnecting }: Pick<CentreInput, 'connection' | 'reconnecting'>) {
  return connection === 'connected' || reconnecting
}

export function decideCentre(input: CentreInput): Centre {
  if (!input.projectOpen) return { kind: 'start' }
  if (input.tab === 'asset') return { kind: 'document' }
  if (hasSession(input)) return { kind: input.tab === 'none' ? 'empty' : 'document' }
  // The build view shows a start under way, and a failed one with its own way to try again.
  if (input.game === 'starting' || input.game === 'failed' || input.connection === 'connecting') {
    return { kind: 'build', line: null }
  }
  const running = input.game === 'listening' || input.game === 'busy' || input.connection === 'error'
  return { kind: 'build', line: running ? 'disconnected' : 'stopped' }
}
