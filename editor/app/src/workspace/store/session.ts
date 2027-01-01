// The connection to the game and what follows from it. Takes over from App.tsx: `url state hello
// error client reconnectPhase schemaDrift mode gameStatus gameError sessionError undoError
// logDiagnostic`.

import type { ServerHello } from '@ludion/protocol'
import { useStore } from 'zustand'
import { createStore } from 'zustand/vanilla'
import type { ProtocolClient } from '../../protocol/client'
import type { ConnectionState } from '../../shell/gameSession'
import { GAME_SLOT, type StageStatus } from '../../shell/host'
import type { DiagnosticView } from '../../viewer/diagnostic'
import { CONNECTED, type ReconnectPhase } from '../../viewer/reconnect'
import { patched } from './patch.ts'
import type { EditorMode } from './types.ts'

const GAME_STOPPED: StageStatus = {
  slot: GAME_SLOT,
  phase: 'stopped',
  url: null,
  scene: null,
  message: null,
  code: null,
  listener: null,
}

export interface Notices {
  readonly session: DiagnosticView | null
  readonly undo: DiagnosticView | null
  readonly log: DiagnosticView | null
}

export interface SessionData {
  readonly client: ProtocolClient | null
  readonly hello: ServerHello | null
  readonly url: string
  readonly connection: ConnectionState
  readonly connectError: string | null
  readonly reconnect: ReconnectPhase
  readonly schemaDrift: DiagnosticView | null
  readonly mode: EditorMode
  readonly playBusy: boolean
  /** The mode is 'edit' but the world from before Play is still held, so Stop can go back to it. */
  readonly playHeld: boolean
  readonly gameStatus: StageStatus
  readonly gameError: string | null
  /** The picture has the keyboard: during Play, or while flying with the right button held. */
  readonly pictureHasKeys: boolean
  readonly notices: Notices
}

export interface SessionStore extends SessionData {
  set(patch: Partial<Omit<SessionData, 'mode' | 'notices'>>): void
  /** The one writer of `mode`. */
  setMode(mode: EditorMode): void
  setNotice(name: keyof Notices, notice: DiagnosticView | null): void
}

export function createSessionStore() {
  return createStore<SessionStore>()((set) => ({
    client: null,
    hello: null,
    url: 'ws://127.0.0.1:9411',
    connection: 'idle',
    connectError: null,
    reconnect: CONNECTED,
    schemaDrift: null,
    mode: 'play',
    playBusy: false,
    playHeld: false,
    gameStatus: GAME_STOPPED,
    gameError: null,
    pictureHasKeys: false,
    notices: { session: null, undo: null, log: null },
    set: (patch) => set((state) => patched<SessionStore>(state, patch)),
    setMode: (mode) => set((state) => patched<SessionStore>(state, { mode })),
    setNotice: (name, notice) =>
      set((state) =>
        state.notices[name] === notice ? state : { notices: { ...state.notices, [name]: notice } },
      ),
  }))
}

export const sessionStore = createSessionStore()

/** The game on screen is being played. `mode` alone also reads 'play' before anything is connected. */
export const selectInPlay = (s: SessionData): boolean =>
  s.connection === 'connected' && s.mode === 'play'

/** There is a Play to stop: one running, or the world from before it still held. */
export const selectStops = (s: SessionData): boolean =>
  selectInPlay(s) || (s.connection === 'connected' && s.playHeld)

export function useSession<T>(selector: (state: SessionStore) => T): T {
  return useStore(sessionStore, selector)
}
