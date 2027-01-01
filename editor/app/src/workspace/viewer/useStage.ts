import { useCallback, useEffect, useState, useSyncExternalStore } from 'react'
import type { ProtocolClient } from '../../protocol/client.ts'
import {
  beforeAttach,
  type StageAttachment,
  type StageSession,
  type StageState,
} from './stageSession.ts'

export interface Stage {
  state: StageState
  /** The connection while the state is `live`. */
  client: ProtocolClient | null
  retry(): void
  addScenes(projectDir: string): void
}

/** Holds a connection that shows `scene` for as long as the caller is mounted. */
export function useStage(session: StageSession, scene: string): Stage {
  const [held, setHeld] = useState<{
    session: StageSession
    scene: string
    attachment: StageAttachment
  } | null>(null)
  useEffect(() => {
    const attachment = session.attach(scene)
    setHeld({ session, scene, attachment })
    return () => attachment.detach()
  }, [session, scene])
  // The first render, and the first with another scene, come before their attachment.
  const own = held?.session === session && held.scene === scene ? held.attachment : null
  const state = useSyncExternalStore(session.watch, () =>
    own ? own.getState() : beforeAttach(session.getState()),
  )
  return {
    state,
    client: state.kind === 'live' ? state.client : null,
    retry: useCallback(() => session.retry(), [session]),
    addScenes: useCallback((dir: string) => void session.addScenes(dir), [session]),
  }
}
