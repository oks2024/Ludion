// One preview engine per stage slot, shared by every viewer tab that uses it.
//
// A tab's document model holds a *lease* while the tab is open, which keeps the engine running. The
// mounted picture *attaches*, which is a connection: a hidden tab has none, so it costs no frames.

import { gateClient } from '../../editor/editGate.ts'
import { isMissingStageScene } from '../../editor/voxel/stage.ts'
import { ProtocolClient, ProtocolError } from '../../protocol/client.ts'
import {
  onStageStatus,
  stageRestart,
  stageStart,
  stageStatus,
  stageStop,
  type StageOpts,
  type StageStatus,
} from '../../shell/host.ts'
import { isTauri } from '../../shell/tauri.ts'
import { addStageScenes } from '../../terminal/pty.ts'
import { diagnosticText, toDiagnostic } from '../../viewer/diagnostic.ts'
import { createDialGate, dial } from '../../viewer/dial.ts'
import {
  CONNECTED,
  DEFAULT_BACKOFF,
  reduce,
  type ReconnectEvent,
  type ReconnectPhase,
} from '../../viewer/reconnect.ts'

export type StageSlotName = 'model' | 'effects'

export type StageFailure = 'missingScenes' | 'stopped' | 'busy' | 'noDesktop' | 'noAnswer' | 'other'

export type StageState =
  | { kind: 'off' }
  | { kind: 'starting' }
  | { kind: 'connecting' }
  | { kind: 'live'; client: ProtocolClient }
  /** Reconnecting by itself. */
  | { kind: 'lost' }
  | { kind: 'failed'; reason: StageFailure; detail: string | null }

const CONNECTING: StageState = { kind: 'connecting' }

/** What a picture that has no connection of its own shows: never another picture's client. */
export function beforeAttach(state: StageState): StageState {
  return state.kind === 'live' || state.kind === 'lost' ? CONNECTING : state
}

export interface StageAttachment {
  detach(): void
  /** The session's state as far as it is about this attachment's own connection. */
  getState(): StageState
}

export interface StageSession {
  /** Keeps the engine running for `scene`, the absolute path of a stage scene. */
  lease(scene: string): { release(): void }
  /**
   * Asks for a connection that shows `scene`, from the file as it is. The latest attachment
   * decides the scene; with none, the latest lease does.
   */
  attach(scene: string): StageAttachment
  getState(): StageState
  watch(fn: () => void): () => void
  retry(): void
  addScenes(projectDir: string): Promise<void>
}

export interface StageHost {
  /** False outside the desktop app, where there is no engine to start. */
  readonly available: boolean
  status(slot: StageSlotName): Promise<StageStatus>
  start(slot: StageSlotName, opts: StageOpts): Promise<StageStatus>
  restart(slot: StageSlotName, opts: StageOpts): Promise<StageStatus>
  stop(slot: StageSlotName): Promise<void>
  watchStatus(slot: StageSlotName, handler: (status: StageStatus) => void): Promise<() => void>
  addScenes(projectDir: string): Promise<unknown>
}

export interface StageTimers {
  set(fn: () => void, ms: number): unknown
  clear(handle: unknown): void
}

export interface StageDeps {
  slot: StageSlotName
  host: StageHost
  createClient(): ProtocolClient
  timers?: StageTimers
  now?: () => number
}

/** How long an engine nobody leases stays up, so the next tab does not wait for a cold start. */
export const STOP_AFTER_MS = 30_000

/** How long an engine has to load the stage scene and reset it before it counts as hung. */
export const LOAD_TIMEOUT_MS = 30_000

/** Phases an event can report late, from an engine that a restart has since replaced. */
const ENDED: readonly StageStatus['phase'][] = ['exited', 'failed', 'busy', 'stopped']

const windowTimers: StageTimers = {
  set: (fn, ms) => setTimeout(fn, ms),
  clear: (handle) => clearTimeout(handle as ReturnType<typeof setTimeout>),
}

/** One engine serves every scene of a folder, so only another folder needs a restart. */
function sameFolder(a: string | null, b: string): boolean {
  const folder = (path: string): string => path.replaceAll('\\', '/').replace(/\/[^/]*$/, '')
  return a !== null && folder(a) === folder(b)
}

function sameState(a: StageState, b: StageState): boolean {
  if (a.kind === 'live') return b.kind === 'live' && a.client === b.client
  if (a.kind === 'failed')
    return b.kind === 'failed' && a.reason === b.reason && a.detail === b.detail
  return a.kind === b.kind
}

export function createStageSession({
  slot,
  host,
  createClient,
  timers = windowTimers,
  now = Date.now,
}: StageDeps): StageSession {
  const listeners = new Set<() => void>()
  let state: StageState = host.available
    ? { kind: 'off' }
    : { kind: 'failed', reason: 'noDesktop', detail: null }

  let leases = 0
  /** The attached pictures, the latest last. */
  const attached: { scene: string }[] = []
  /** The scene the latest lease asked for. */
  let wanted: string | null = null
  /** The scene the engine was started with; null when there is no engine of ours. */
  let started: string | null = null
  let engine: StageStatus | null = null
  let stopTimer: unknown = null
  let stopping: Promise<void> = Promise.resolve()
  let watching: Promise<unknown> | null = null
  /** Bumped by every start and stop, so that an older one's answer is ignored. */
  let generation = 0
  let inFlight = false
  /** A status that arrived while a start call was still unanswered. */
  let early: StageStatus | null = null
  /** An end was reported while a start call was still unanswered. */
  let doubt = false
  /** Counts the status events, so that an answer older than one is ignored. */
  let events = 0

  const target = (): string | null => attached.at(-1)?.scene ?? wanted

  const gate = createDialGate()
  let client: ProtocolClient | null = null
  let dialedUrl: string | null = null
  let link: ReconnectPhase = CONNECTED
  let linkTimer: unknown = null
  let loadTimer: unknown = null

  const stopLoadTimer = (): void => {
    if (loadTimer !== null) timers.clear(loadTimer)
    loadTimer = null
  }

  const set = (next: StageState): void => {
    if (sameState(state, next)) return
    state = next
    for (const fn of [...listeners]) fn()
  }

  const fail = (reason: StageFailure, detail: string | null): void =>
    set({ kind: 'failed', reason, detail })

  const closeConnection = (): void => {
    gate.invalidate()
    stopLoadTimer()
    if (linkTimer !== null) timers.clear(linkTimer)
    linkTimer = null
    link = CONNECTED
    dialedUrl = null
    const old = client
    client = null
    old?.close()
  }

  const engineGone = (reason: StageFailure, detail: string | null): void => {
    started = null
    closeConnection()
    fail(reason, detail)
  }

  const goOff = (): void => {
    started = null
    engine = null
    closeConnection()
    set({ kind: 'off' })
  }

  const dispatch = (event: ReconnectEvent): void => {
    const next = reduce(link, event, DEFAULT_BACKOFF, now())
    link = next.phase
    if (link.kind === 'failed') {
      dialedUrl = null
      fail('stopped', 'Could not connect to the preview.')
      return
    }
    for (const effect of next.effects) {
      if (effect.type === 'connect') void connect()
      else linkTimer = timers.set(() => dispatch({ type: 'timer' }), effect.delayMs)
    }
  }

  const linkDown = (): void => {
    set(state.kind === 'live' || state.kind === 'lost' ? { kind: 'lost' } : { kind: 'connecting' })
    dispatch({ type: link.kind === 'connected' ? 'lost' : 'failed' })
  }

  const connect = async (): Promise<void> => {
    const url = dialedUrl
    const scene = target()
    if (url === null || scene === null) return
    const next = createClient()
    client = next
    const outcome = await dial(next, url, gate)
    if (outcome.kind === 'superseded') return
    if (outcome.kind === 'failed') {
      client = null
      linkDown()
      return
    }
    next.onClose(() => {
      if (client !== next) return
      client = null
      stopLoadTimer()
      linkDown()
    })
    loadTimer = timers.set(() => {
      loadTimer = null
      engineGone('noAnswer', null)
    }, LOAD_TIMEOUT_MS)
    try {
      // Another tab may have left its subject on the stage. Nothing here is edited work.
      const file = scene.split(/[\\/]/).pop() ?? scene
      await next.call({ method: 'scene.load', params: { path: file } })
      // A load keeps these, and another tab or client may have left them changed.
      await next.call({ method: 'sim.set_speed', params: { speed: 1 } })
      await next.call({ method: 'sim.resume' })
      await next.call({ method: 'render.debug', params: { categories: [], view: null } })
    } catch (error) {
      if (client !== next) return
      stopLoadTimer()
      client = null
      next.close()
      if (error instanceof ProtocolError) {
        dialedUrl = null
        link = CONNECTED
        fail('other', diagnosticText(toDiagnostic(error)))
      } else {
        linkDown()
      }
      return
    }
    if (client !== next) return
    stopLoadTimer()
    link = CONNECTED
    set({ kind: 'live', client: next })
  }

  const connectFresh = (): void => {
    closeConnection()
    dialedUrl = engine?.url ?? null
    set({ kind: 'connecting' })
    void connect()
  }

  const apply = (status: StageStatus): void => {
    engine = status
    switch (status.phase) {
      case 'starting':
        closeConnection()
        set({ kind: 'starting' })
        break
      case 'listening':
        if (attached.length === 0) set({ kind: 'connecting' })
        else if (status.url !== dialedUrl) connectFresh()
        break
      case 'failed':
        engineGone('other', status.message)
        break
      case 'exited':
        engineGone('stopped', status.message)
        break
      case 'busy':
        engineGone('busy', status.message)
        break
      case 'stopped':
        goOff()
        break
    }
  }

  /** Applies what the host says is true now, unless something newer has happened meanwhile. */
  const askHost = (): void => {
    const run = generation
    const seen = events
    void host.status(slot).then(
      (current) => {
        if (run === generation && seen === events) apply(current)
      },
      () => {},
    )
  }

  const onStatus = (status: StageStatus): void => {
    if (started === null) return
    events++
    const ended = ENDED.includes(status.phase)
    if (inFlight) {
      if (ended) doubt = true
      else if (sameFolder(status.scene, started)) early = status
    } else if (ended) {
      askHost()
    } else {
      apply(status)
    }
  }

  const startEngine = async (restart: boolean): Promise<void> => {
    const scene = target()
    if (scene === null) return
    const run = ++generation
    started = scene
    engine = null
    early = null
    doubt = false
    inFlight = true
    closeConnection()
    set({ kind: 'starting' })
    try {
      await stopping
      await (watching ??= host.watchStatus(slot, onStatus).catch((error: unknown) => {
        watching = null
        throw error
      }))
      if (run !== generation) return
      if (!restart) {
        const current = await host.status(slot)
        if (run !== generation) return
        restart =
          (current.phase === 'listening' || current.phase === 'starting') &&
          !sameFolder(current.scene, scene)
      }
      const answer = await (restart
        ? host.restart(slot, { scene })
        : host.start(slot, { scene }))
      if (run !== generation) return
      inFlight = false
      // The answer is the status at the time of the call; an event may already be past it.
      const newer = early as StageStatus | null
      apply(answer.phase === 'starting' && newer !== null ? newer : answer)
      if (doubt && started !== null) askHost()
    } catch (error) {
      if (run !== generation) return
      inFlight = false
      const text = String(error)
      engineGone(isMissingStageScene(text) ? 'missingScenes' : 'other', text)
    }
  }

  /** Puts the target scene on a clean connection, restarting the engine for another folder. */
  const retarget = (): void => {
    const scene = target()
    if (scene === null || started === null) return
    if (!sameFolder(started, scene)) void startEngine(true)
    else if (engine?.phase === 'listening' && !inFlight) connectFresh()
  }

  const stop = (): void => {
    stopTimer = null
    generation++
    inFlight = false
    wanted = null
    goOff()
    stopping = host.stop(slot).catch(() => {})
  }

  return {
    lease(scene) {
      if (!host.available) return { release() {} }
      if (stopTimer !== null) timers.clear(stopTimer)
      stopTimer = null
      leases++
      wanted = scene
      if (started === null) void startEngine(false)
      // A hidden tab's lease leaves the scene under a picture alone.
      else if (attached.length === 0 && !sameFolder(started, scene)) void startEngine(true)
      let held = true
      return {
        release() {
          if (!held) return
          held = false
          leases--
          if (leases === 0) stopTimer = timers.set(stop, STOP_AFTER_MS)
        },
      }
    },
    attach(scene) {
      const entry = { scene }
      attached.push(entry)
      retarget()
      let held = true
      return {
        getState: () => (attached.at(-1) === entry ? state : beforeAttach(state)),
        detach() {
          if (!held) return
          held = false
          const shown = attached.at(-1) === entry
          attached.splice(attached.indexOf(entry), 1)
          if (attached.length > 0) {
            if (shown) retarget()
            return
          }
          closeConnection()
          if (state.kind === 'live' || state.kind === 'lost') set({ kind: 'connecting' })
        },
      }
    },
    getState: () => state,
    watch(fn) {
      listeners.add(fn)
      return () => {
        listeners.delete(fn)
      }
    },
    retry() {
      if (!host.available || wanted === null) return
      if (started === null) void startEngine(true)
      else if (engine?.phase === 'listening' && attached.length > 0) connectFresh()
    },
    async addScenes(projectDir) {
      if (!host.available) return
      try {
        await host.addScenes(projectDir)
      } catch (error) {
        // A working preview is not replaced by the news that adding the scenes failed.
        if (started === null) fail('other', String(error))
        else console.warn('Adding the preview stage failed.', error)
        return
      }
      if (started === null) await startEngine(true)
    },
  }
}

const desktopHost: StageHost = {
  get available() {
    return isTauri()
  },
  status: stageStatus,
  start: stageStart,
  restart: stageRestart,
  stop: stageStop,
  watchStatus: onStageStatus,
  addScenes: addStageScenes,
}

const sessions = new Map<StageSlotName, StageSession>()

export function stageFor(slot: StageSlotName): StageSession {
  let session = sessions.get(slot)
  if (session === undefined) {
    session = createStageSession({
      slot,
      host: desktopHost,
      createClient: () => gateClient(new ProtocolClient(), () => 0, () => {}),
    })
    sessions.set(slot, session)
  }
  return session
}
