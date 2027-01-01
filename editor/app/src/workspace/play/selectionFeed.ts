// The one poll of the selected objects. Whoever shows their values reads it, so that the Inspector,
// the tag and the timeline together ask the engine once.

import type { ProtocolClient } from '../../protocol/client'
import { documentVisible } from '../../viewer/usePolling.ts'
import { sceneStore } from '../store/scene.ts'
import { entityKey, selectionStore } from '../store/selection.ts'
import { sessionStore } from '../store/session.ts'
import type { EntityId } from '../store/types.ts'
import { watch } from '../store/watch.ts'
import { queryWithAnimation, type WatchMatch } from './readAnimation.ts'

export type FeedObject = Omit<WatchMatch, 'entity'>

export interface FeedAnswer {
  readonly ids: readonly EntityId[]
  /** Every name was asked for. */
  readonly full: boolean
  /** What `before` returned. */
  readonly asked: number
  /** `performance.now()` of the answer. */
  readonly at: number
  readonly frame: number | null
  readonly gameFrame: number | null
  readonly animationKnown: boolean
  /** By `entityKey`. */
  readonly objects: ReadonlyMap<string, FeedObject>
}

export interface FeedReader {
  /** Component names for a full answer. */
  names?(): readonly string[]
  /** What is on screen now, for the quick answers. */
  shown?(): readonly string[]
  /** Other objects, such as the camera. */
  also?(): readonly EntityId[]
  before?(): number
  onAnswer(answer: FeedAnswer): void
}

export interface SelectionFeed {
  read(reader: FeedReader): () => void
  askNow(): void
}

export interface FeedDeps {
  now(): number
  /** Returns what cancels it. */
  setTimer(fn: () => void, ms: number): () => void
  visible(): boolean
  onVisibility(fn: () => void): () => void
}

const FAST_MS = 100
const POLL_MS = 300
const MANY = 50
const SLOW_MS = 1000
const FULL_MS = 1000

const browser: FeedDeps = {
  now: () => performance.now(),
  setTimer: (fn, ms) => {
    const timer = setTimeout(fn, ms)
    return () => clearTimeout(timer)
  },
  visible: documentVisible,
  onVisibility: (fn) => {
    if (typeof document === 'undefined') return () => {}
    document.addEventListener('visibilitychange', fn)
    return () => document.removeEventListener('visibilitychange', fn)
  },
}

const keysOf = (ids: readonly EntityId[]) => ids.map(entityKey).join()

export function createSelectionFeed(client: ProtocolClient, deps: FeedDeps = browser): SelectionFeed {
  const readers = new Set<FeedReader>()
  const logged = new WeakSet<FeedReader>()
  let cancel: (() => void) | null = null
  let flying = false
  let again = false
  let wantFull = true
  let fullAt = 0
  let frames: readonly [number | null, number | null] = [null, null]
  let unwatch: (() => void)[] = []

  const idle = () => readers.size === 0 || selectionStore.getState().ids.length === 0 || !deps.visible()

  const stop = () => {
    cancel?.()
    cancel = null
  }

  const schedule = (ms: number) => {
    stop()
    if (idle()) return
    cancel = deps.setTimer(() => {
      cancel = null
      void ask()
    }, ms)
  }

  const interval = (): number => {
    const { length } = selectionStore.getState().ids
    if (length > MANY) return SLOW_MS
    const [last, previous] = frames
    return length === 1 && previous !== null && last !== previous ? FAST_MS : POLL_MS
  }

  const askNow = () => {
    wantFull = true
    if (flying) again = true
    // A timer, so that the changes of one turn make one request.
    else schedule(0)
  }

  const ask = async () => {
    if (flying || idle()) return
    const ids = selectionStore.getState().ids
    const epoch = sceneStore.getState().epoch
    const session = sessionStore.getState().client
    const sentAt = deps.now()
    // Due now if the next one would be too late.
    const full = wantFull || sentAt - fullAt >= FULL_MS - interval()
    const asking: { reader: FeedReader; asked: number }[] = []
    const include = new Set<string>()
    const entities = new Map(ids.map((id) => [entityKey(id), id]))
    for (const reader of readers) {
      // One reader that fails must not silence the others.
      try {
        const asked = reader.before?.() ?? 0
        const names = [...(reader.shown?.() ?? []), ...((full ? reader.names?.() : undefined) ?? [])]
        const others = reader.also?.() ?? []
        for (const name of names) include.add(name)
        for (const id of others) entities.set(entityKey(id), id)
        asking.push({ reader, asked })
      } catch (error) {
        if (!logged.has(reader)) console.error(error)
        logged.add(reader)
      }
    }
    flying = true
    again = false
    wantFull = false
    let found = null
    try {
      found = await queryWithAnimation(client, { include: [...include], entities: [...entities.values()] })
    } catch {
      // The next one asks again; a lost connection is the window's to report.
    }
    flying = false
    const stale =
      keysOf(selectionStore.getState().ids) !== keysOf(ids) ||
      sceneStore.getState().epoch !== epoch ||
      sessionStore.getState().client !== session
    if (found === null || stale) {
      wantFull ||= full
      schedule(stale || again ? 0 : interval())
      return
    }
    if (full) fullAt = sentAt
    frames = [found.frame, frames[0]]
    schedule(again ? 0 : Math.max(0, interval() - (deps.now() - sentAt)))
    const answer = {
      ids,
      full,
      at: deps.now(),
      frame: found.frame,
      gameFrame: found.gameFrame,
      animationKnown: found.animationKnown,
      objects: new Map(found.matches.map(({ entity, ...object }) => [entityKey(entity), object])),
    }
    for (const { reader, asked } of asking) {
      if (!readers.has(reader)) continue
      try {
        reader.onAnswer({ ...answer, asked })
      } catch (error) {
        console.error(error)
      }
    }
  }

  const listen = () => {
    unwatch = [
      watch(selectionStore, (state, previous) => {
        if (state.ids !== previous.ids) askNow()
      }),
      watch(sessionStore, (state, previous) => {
        if (state.mode !== previous.mode || state.playBusy !== previous.playBusy) askNow()
      }),
      deps.onVisibility(() => (deps.visible() ? askNow() : stop())),
    ]
  }

  return {
    read(reader) {
      if (readers.size === 0) listen()
      readers.add(reader)
      askNow()
      return () => {
        if (!readers.delete(reader) || readers.size > 0) return
        stop()
        for (const undo of unwatch) undo()
        unwatch = []
        frames = [null, null]
      }
    },
    askNow,
  }
}

const feeds = new WeakMap<ProtocolClient, SelectionFeed>()

export function selectionFeed(client: ProtocolClient): SelectionFeed {
  let feed = feeds.get(client)
  if (feed === undefined) {
    feed = createSelectionFeed(client)
    feeds.set(client, feed)
  }
  return feed
}
