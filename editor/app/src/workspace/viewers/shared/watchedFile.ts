// A read-only document that follows its file and every file its loader reads.

import { useSyncExternalStore } from 'react'
import { isMissing, projectFiles, type ProjectFiles } from './projectFiles.ts'

const POLL_MS = 1000

/** Message: plain English, says what to do next. */
export class FileError extends Error {
  readonly file: string | null
  readonly line: number | null
  /** The technical words, such as the parser's sentence. Shown smaller, under the message. */
  readonly detail?: string
  constructor(message: string, at?: { file?: string; line?: number | null; detail?: string }) {
    super(message)
    this.name = 'FileError'
    this.file = at?.file ?? null
    this.line = at?.line ?? null
    this.detail = at?.detail
  }
}

export interface FileProblem {
  readonly message: string
  readonly file: string
  readonly line: number | null
  readonly detail?: string
}

export interface Watched<D> {
  /** The newest good value. It stays when the file breaks or goes. */
  readonly doc: D | null
  readonly problem: FileProblem | null
  /** Nothing has been read yet. */
  readonly loading: boolean
}

export interface WatchedFile<D> {
  getSnapshot(): Watched<D>
  watch(fn: () => void): () => void
  /** Polls once a second while shown, and at once on becoming shown. Starts hidden. */
  setShown(shown: boolean): void
  reload(): void
  dispose(): void
}

/** The files one load read, with their stamps; null for a missing one. */
type Seen = Map<string, number | null>

const stampOf = (files: ProjectFiles, name: string) =>
  files.stamp(name).then(
    (stamp) => stamp,
    () => null,
  )

/** `files`, noting in `seen` what is read. */
function noting(files: ProjectFiles, seen: Seen): ProjectFiles {
  // Stamped before the read: a write in between shows up as a change at the next poll.
  const read = async <T>(name: string, get: () => Promise<T>): Promise<T> => {
    let missing = false
    const stamp = await files.stamp(name).then(
      (stamp) => stamp,
      (error: unknown) => {
        missing = isMissing(error)
        return null
      },
    )
    // A second read keeps the first stamp, which is the older.
    if (!seen.has(name)) seen.set(name, stamp)
    try {
      return await get()
    } catch (error) {
      if (!missing && !isMissing(error)) throw error
      throw new FileError(`The file ${name} is gone. Put it back, or close this tab.`, {
        file: name,
      })
    }
  }
  return {
    readText: (name) => read(name, () => files.readText(name)),
    readPicture: (name) => read(name, () => files.readPicture(name)),
    stamp: (name) => read(name, () => files.stamp(name)),
    list: (folder, ending) => files.list(folder, ending),
  }
}

function problemOf(error: unknown, file: string): FileProblem {
  if (error instanceof FileError) {
    const { message, line, detail } = error
    return { message, file: error.file ?? file, line, detail }
  }
  return { message: error instanceof Error ? error.message : String(error), file, line: null }
}

const same = (a: FileProblem | null, b: FileProblem | null) =>
  a === b ||
  (a !== null && b !== null && a.message === b.message && a.file === b.file &&
    a.line === b.line &&
    a.detail === b.detail)

/**
 * `load` runs at creation and after a change. Every file it reads through `files` is followed,
 * also one that was missing: there is no list of dependencies to keep.
 */
export function createWatchedFile<D>(options: {
  file: string
  load(text: string, files: ProjectFiles): D | Promise<D>
}): WatchedFile<D> {
  const { file } = options
  let snapshot: Watched<D> = { doc: null, problem: null, loading: true }
  const listeners = new Set<() => void>()
  let seen: Seen = new Map()
  /** The newest run; an older one's result is dropped. */
  let token = 0
  let running = false
  let polling = false
  let timer: ReturnType<typeof setInterval> | null = null
  let disposed = false

  const publish = (next: Watched<D>) => {
    const { doc, problem, loading } = snapshot
    if (next.doc === doc && next.loading === loading && same(next.problem, problem)) return
    snapshot = next
    for (const listener of listeners) listener()
  }

  const run = async () => {
    const mine = ++token
    const read: Seen = new Map()
    running = true
    let next: Watched<D>
    try {
      const files = noting(projectFiles(), read)
      const doc = await options.load(await files.readText(file), files)
      next = { doc, problem: null, loading: false }
    } catch (error) {
      next = { doc: snapshot.doc, problem: problemOf(error, file), loading: false }
    }
    if (mine !== token) return
    running = false
    // Also after a failure, so that repairing any of the files loads again.
    seen = read
    publish(next)
  }

  const changed = async () => {
    const files = projectFiles()
    for (const [name, stamp] of seen) {
      if ((await stampOf(files, name)) !== stamp) return true
    }
    return false
  }

  const poll = async () => {
    if (running || polling) return
    polling = true
    const before = token
    const differs = await changed()
    polling = false
    if (differs && token === before && timer !== null) void run()
  }

  const stop = () => {
    if (timer !== null) clearInterval(timer)
    timer = null
  }

  void run()

  return {
    getSnapshot: () => snapshot,
    watch(fn) {
      listeners.add(fn)
      return () => {
        listeners.delete(fn)
      }
    },
    setShown(shown) {
      if (!shown) return stop()
      if (disposed || timer !== null) return
      timer = setInterval(() => void poll(), POLL_MS)
      void poll()
    },
    reload() {
      if (!disposed) void run()
    },
    dispose() {
      disposed = true
      token++
      stop()
      listeners.clear()
    },
  }
}

export function useWatched<D>(watched: WatchedFile<D>): Watched<D> {
  return useSyncExternalStore(watched.watch, watched.getSnapshot)
}
