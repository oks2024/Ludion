// Keeps the engine's debug draw in step with the choice of the menu.
//
// The engine's set is shared by all its clients, so each write is: read what is there, and change only
// what was clicked. Attaching only adds. One exchange runs at a time, and a write takes the clicks as
// they are when it is sent, so the newest wins.

import type { Command } from '@ludion/protocol'
import { ProtocolError, type ProtocolClient } from '../../../protocol/client.ts'
import { toDiagnostic, type DiagnosticView } from '../../../viewer/diagnostic.ts'
import { projectStore } from '../../store/project.ts'
import { sessionStore } from '../../store/session.ts'
import { watch } from '../../store/watch.ts'
import { overlayStore, type OverlayStore } from './overlayStore.ts'
import {
  available,
  nextCategories,
  OVERLAYS,
  shownChoice,
  wantedCategories,
  type OverlayId,
} from './overlays.ts'

export type DebugClient = Pick<ProtocolClient, 'call'>

export interface OverlaySync {
  /** A new connection, or none: reads, then adds what is wanted and missing. */
  clientChanged(): void
  /** Another project's choice on the same connection: adds what it wants. */
  opened(): void
  /** An overlay was clicked. */
  chosen(): void
  /** Reads again what the engine draws; writes nothing. */
  refresh(): void
  /** Takes off what this window switched on; waits `ms` at most and never throws. */
  leave(ms: number): Promise<void>
  /** Resolves when nothing is on the way. */
  idle(): Promise<void>
}

interface Reply {
  readonly enabled: readonly string[]
  readonly drawn: readonly string[]
  readonly known: readonly string[] | null
}

/** The engine's own categories; null from an engine that does not send them. */
function readKnown(reply: unknown): readonly string[] | null {
  const known = (reply as { known?: unknown }).known
  return Array.isArray(known) ? (known as string[]) : null
}

async function debug(client: DebugClient, categories?: string[]): Promise<Reply> {
  const params = categories === undefined ? {} : { categories }
  const command: Command = { method: 'render.debug', params }
  const reply = (await client.call(command)) as unknown as Partial<Reply>
  return { enabled: reply.enabled ?? [], drawn: reply.drawn ?? [], known: readKnown(reply) }
}

const sameSet = (a: readonly string[], b: readonly string[]): boolean =>
  a.length === b.length && a.every((name) => b.includes(name))

const EVERYTHING: DiagnosticView = {
  code: null,
  message: 'Another program has switched every overlay on.',
  help: 'Switch them off in that program to choose here again.',
}

export function createOverlaySync({
  client,
  store,
  report,
}: {
  client(): DebugClient | null
  store: OverlayStore
  report(problem: DiagnosticView): void
}): OverlaySync {
  let tail: Promise<void> = Promise.resolve()
  let writeWaiting = false
  let readWaiting = false
  let left = false
  /** The next write also adds what is wanted. */
  let attaching = false
  /** The categories this window switched on: all that leaving takes off. */
  let ours = new Set<string>()

  const queue = (job: () => Promise<void>): void => {
    tail = tail.then(job).catch(() => {})
  }

  const show = ({ enabled, known, drawn }: Reply): void =>
    store.getState().setEngine({ enabled, known, drawn })

  const write = async (): Promise<void> => {
    writeWaiting = false
    const target = client()
    if (target === null || left) return
    const same = (): boolean => client() === target
    const current = (): boolean => same() && !left
    let clicks = store.getState().pending
    try {
      const seen = await debug(target)
      if (!current()) return
      show(seen)
      const { wanted, pending } = store.getState()
      clicks = pending
      const add: string[] = []
      const remove: string[] = []
      if (attaching) {
        attaching = false
        // Wanted counts as ours even when it is on already: this window would have switched it on.
        for (const category of wantedCategories(wanted, seen.known)) {
          ours.add(category)
          add.push(category)
        }
      }
      for (const overlay of OVERLAYS) {
        const on = clicks[overlay.id]
        if (on === undefined || !available(overlay, seen.known)) continue
        if (on) add.push(overlay.category)
        else remove.push(overlay.category)
      }
      const next = nextCategories(seen.enabled, add, remove)
      const switched = add.filter((name) => !seen.enabled.includes(name))
      if (seen.enabled.includes('all')) {
        if (Object.keys(clicks).length > 0) report(EVERYTHING)
      } else {
        if (!sameSet(seen.enabled, next)) {
          const after = await debug(target, next)
          if (!same()) return
          for (const category of switched) ours.add(category)
          if (!left) show(after)
        }
        for (const category of remove) ours.delete(category)
      }
      store.getState().settle(clicks)
    } catch (error) {
      // Anything else is the connection going, which the next client answers.
      if (!current() || !(error instanceof ProtocolError)) return
      if (Object.keys(clicks).length > 0) report(toDiagnostic(error))
      store.getState().settle(clicks)
    }
  }

  const read = async (): Promise<void> => {
    readWaiting = false
    const target = client()
    if (target === null || left) return
    const reply = await debug(target)
    if (client() === target && !left) show(reply)
  }

  const chosen = (): void => {
    if (writeWaiting) return
    writeWaiting = true
    queue(write)
  }

  const attach = (): void => {
    attaching = true
    chosen()
  }

  return {
    chosen,
    opened: attach,
    clientChanged() {
      left = false
      // A queued exchange may hang on the old client.
      tail = Promise.resolve()
      writeWaiting = false
      readWaiting = false
      ours = new Set()
      store.setState({ pending: {}, enabled: null, known: null, drawn: null })
      if (client() !== null) attach()
    },
    refresh() {
      if (readWaiting) return
      readWaiting = true
      queue(read)
    },
    async leave(ms) {
      const target = client()
      left = true
      if (target === null) return
      queue(async () => {
        const seen = await debug(target)
        const next = nextCategories(seen.enabled, [], [...ours])
        if (!seen.enabled.includes('all') && !sameSet(seen.enabled, next)) await debug(target, next)
      })
      let timer: ReturnType<typeof setTimeout> | undefined
      await Promise.race([tail, new Promise<void>((done) => (timer = setTimeout(done, ms)))])
      clearTimeout(timer)
    },
    idle: () => tail,
  }
}

let installed: OverlaySync | null = null

/** Returns the undo, which puts back what was installed before. */
export function installOverlaySync(next: OverlaySync): () => void {
  const previous = installed
  installed = next
  return () => {
    installed = previous
  }
}

export const overlaySync = (): OverlaySync | null => installed

/** The ticks of the window's menu. */
export function shownOverlays() {
  const { wanted, pending, enabled, known } = overlayStore.getState()
  return shownChoice(wanted, pending, enabled, known)
}

export function chooseOverlay(id: OverlayId, on: boolean): void {
  overlayStore.getState().setChoice(id, on)
  installed?.chosen()
}

/** The window's overlays: follows the game's connection and the open project. */
export function installOverlays(report: (problem: DiagnosticView) => void) {
  const live = (): ProtocolClient | null => {
    const { connection, client } = sessionStore.getState()
    return connection === 'connected' ? client : null
  }
  const sync = createOverlaySync({ client: live, store: overlayStore, report })
  const uninstall = installOverlaySync(sync)
  overlayStore.getState().open(projectStore.getState().projectDir())
  let client = live()
  sync.clientChanged()
  const unwatchSession = watch(sessionStore, () => {
    if (live() === client) return
    client = live()
    sync.clientChanged()
  })
  const unwatchProject = watch(projectStore, () => {
    const dir = projectStore.getState().projectDir()
    if (dir === overlayStore.getState().project) return
    overlayStore.getState().open(dir)
    sync.opened()
  })
  return {
    /** For disconnect and for a switch of project, while the client still answers. */
    leave: (ms = 500) => sync.leave(ms),
    uninstall() {
      unwatchSession()
      unwatchProject()
      uninstall()
    },
  }
}
