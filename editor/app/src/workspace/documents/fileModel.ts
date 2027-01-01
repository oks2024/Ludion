// A document over one text file, written only when the person saves. The draft store keeps the
// unsaved text outside the viewer and lists the file, so every exit asks about it.

import { CodeSession, type CodeSnapshot } from '../../editor/systems/codeSession'
import { draftKey, drafts as appDrafts, type DraftStore } from '../../editor/systems/drafts'
import type { SyncPhase } from '../../editor/systems/fileSync'
import type { FileIo } from '../../editor/systems/syncedFile'
import { HOST_IO } from '../../editor/systems/useSyncedFile'
import { toDiagnostic } from '../../viewer/diagnostic'
import { services } from '../services.ts'
import type { DocumentHost, DocumentModel } from './contract.ts'

const POLL_MS = 1000

const CHANGED_OUTSIDE =
  'The file was changed outside the editor. Choose Reload or Keep mine, then save.'

export interface FileSnapshot<D> {
  readonly doc: D | null
  readonly phase: SyncPhase
  readonly loadError: string | null
  readonly saveError: string | null
  /** The document was opened with edits that were never saved. */
  readonly restored: boolean
  /** The file is gone from the disk. `keepMine` lets the next save write it again. */
  readonly deleted: boolean
}

export interface FileModel<D> extends DocumentModel {
  getSnapshot(): FileSnapshot<D>
  watch(fn: () => void): () => void
  edit(next: D): void
  save(): Promise<{ saved: true } | { saved: false; why: string }>
  reload(): void
  keepMine(): void
  setShown(shown: boolean): void
  dispose(): void
}

export interface FileModelOptions<D> {
  /** Absolute. */
  readonly path: string
  readonly host: DocumentHost
  /** May throw: the text is then not shown, and the last good document stays. */
  parse(text: string): D
  source(doc: D): string
  /** Starts once the file is on disk; a save never waits for it. */
  afterWrite?(path: string): Promise<void> | void
  /** The document was replaced from the disk (not the first load): an own history is void. */
  onReplaced?(): void
  /** Which of the tab's parts this file is (`DocumentHost.setUnsaved`). */
  readonly part?: string
  readonly io?: FileIo
  readonly drafts?: DraftStore
}

const DELETED =
  'This file was deleted outside the editor. Choose Keep mine, then save it again.'

const unixLines = (text: string): string => text.replace(/\r\n?/g, '\n')

// Windows' "file not found" and "path not found", as the host words them.
const isMissing = (error: unknown): boolean => /\(os error [23]\)$/.test(toDiagnostic(error).message)

export function createFileModel<D>(options: FileModelOptions<D>): FileModel<D> {
  const { path, host, parse, source } = options
  const io = options.io ?? HOST_IO
  const drafts = options.drafts ?? appDrafts
  const listeners = new Set<() => void>()
  let snapshot: FileSnapshot<D> = {
    doc: null,
    phase: 'clean',
    loadError: null,
    saveError: null,
    restored: false,
    deleted: false,
  }
  /** `keepMine` was chosen for a deleted file: the next write may create it. */
  let recreate = false
  /** What a `stat` of a deleted file throws: the snapshot shows `deleted`, not a save error. */
  const gone = new Error(DELETED)
  let replaced = false
  /** The text `snapshot.doc` or `snapshot.loadError` came from. */
  let seen: string | null = null
  let timer: ReturnType<typeof setInterval> | null = null
  let opening: Promise<void> | null = null
  let loaded = false
  let disposed = false
  let marked = false

  const publish = (patch: Partial<FileSnapshot<D>>): void => {
    const next = { ...snapshot, ...patch }
    const keys = Object.keys(next) as (keyof FileSnapshot<D>)[]
    if (keys.every((key) => Object.is(next[key], snapshot[key]))) return
    snapshot = next
    const mark = next.phase !== 'clean'
    if (mark !== marked) {
      marked = mark
      if (mark) host.setUnsaved(true, { listedAs: `draft:${draftKey(path)}` }, options.part)
      else host.setUnsaved(false, undefined, options.part)
    }
    listeners.forEach((listener) => listener())
  }

  const read = (text: string): Partial<FileSnapshot<D>> => {
    if (text === seen) return {}
    seen = text
    try {
      return { doc: parse(text), loadError: null }
    } catch (error) {
      return { loadError: `The file could not be read: ${toDiagnostic(error).message}` }
    }
  }

  const onChange = ({ phase, saveError }: CodeSnapshot): void => {
    const text = session.text()
    if (phase === 'clean') recreate = false
    publish({
      ...(text === null ? {} : read(text)),
      phase,
      saveError: saveError === String(gone) ? null : saveError,
      restored: snapshot.restored && phase !== 'clean',
    })
    if (replaced) {
      replaced = false
      options.onReplaced?.()
    }
  }

  const found = (): void => {
    recreate = false
    if (!disposed) publish({ deleted: false })
  }

  const watched: FileIo = {
    read: (file) => io.read(file),
    stat: async (file) => {
      try {
        const stamp = await io.stat(file)
        found()
        return stamp
      } catch (error) {
        if (!isMissing(error)) throw error
        if (!disposed) publish({ deleted: true, saveError: null })
        const draft = drafts.get(path)
        // The stamp the edits stand on makes the session write over nothing.
        if (recreate && draft !== undefined) return { mtimeMs: draft.baseMtime as number }
        throw gone
      }
    },
    write: async (file, text) => {
      const written = await io.write(file, text)
      found()
      return written
    },
  }

  // The session's own text is read in `onChange`, which follows every replacement.
  const session = new CodeSession(path, watched, drafts, () => (replaced = true), onChange)

  const open = async (): Promise<void> => {
    let text: string | null = null
    let failure = ''
    try {
      text = await io.read(path)
    } catch (error) {
      failure = toDiagnostic(error).message
    }
    if (disposed) return
    const draft = drafts.get(path)
    // Without a text there is no document: an empty one would be saved over the file.
    if (text === null && draft === undefined) {
      publish({ loadError: `The file could not be read: ${failure}` })
      return
    }
    loaded = true
    if (draft !== undefined) publish({ restored: true, phase: 'dirty' })
    await session.load(text ?? '')
  }

  const ensureOpen = (): Promise<void> => {
    opening ??= open().finally(() => {
      opening = null
    })
    return opening
  }

  const poll = (): void => {
    if (!loaded) void ensureOpen()
    else if (opening === null) void session.poll()
  }

  void ensureOpen()

  return {
    getSnapshot: () => snapshot,
    watch: (fn) => {
      listeners.add(fn)
      return () => {
        listeners.delete(fn)
      }
    },
    edit: (next) => {
      if (disposed || session.text() === null || snapshot.loadError !== null) return
      const text = unixLines(source(next))
      seen = text
      publish({ doc: next })
      session.edit(text)
    },
    save: async () => {
      if (session.text() === null) {
        return { saved: false, why: snapshot.loadError ?? 'The file is still being opened.' }
      }
      const wrote = snapshot.phase !== 'clean'
      // A clean session writes nothing, so only a look at the disk can tell that the file is gone.
      if (wrote) await session.save()
      else await watched.stat(path).catch(() => {})
      // `CodeSession.save` says nothing when it holds back, so the state after it decides.
      if (snapshot.deleted && !recreate) return { saved: false, why: DELETED }
      if (snapshot.phase === 'conflict') return { saved: false, why: CHANGED_OUTSIDE }
      if (snapshot.saveError !== null) {
        return { saved: false, why: `The file could not be written: ${snapshot.saveError}` }
      }
      if (wrote) {
        void (async () => options.afterWrite?.(path))().catch((error) =>
          services().report(toDiagnostic(error)),
        )
      }
      return { saved: true }
    },
    reload: () => session.reload(),
    keepMine: () => {
      if (!snapshot.deleted) return session.keepMine()
      const text = session.text()
      if (disposed || text === null) return
      if (snapshot.phase === 'conflict') session.keepMine()
      session.edit(text)
      recreate = true
    },
    setShown: (shown) => {
      if (disposed || shown === (timer !== null)) return
      if (timer !== null) {
        clearInterval(timer)
        timer = null
        return
      }
      poll()
      timer = setInterval(poll, POLL_MS)
    },
    dispose: () => {
      disposed = true
      if (timer !== null) clearInterval(timer)
      timer = null
      session.dispose()
    },
  }
}
