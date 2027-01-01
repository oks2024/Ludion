// The open tabs and their life from open to close. Takes over from App.tsx: `activeView`.

import { useStore } from 'zustand'
import { createStore } from 'zustand/vanilla'
import { draftKey } from '../../editor/systems/drafts'
import { unsavedList, type UnsavedEntry, type UnsavedList } from '../../shell/unsaved'
import { toDiagnostic } from '../../viewer/diagnostic'
import type { AssetRef } from '../assets.ts'
import type { DocumentHost, DocumentKind, DocumentModel, DocumentModule } from '../documents/contract.ts'
import { DOCUMENT_KINDS, kindFor } from '../documents/kinds.ts'
import { services } from '../services.ts'

export interface DocumentTab {
  readonly id: string
  readonly kind: DocumentKind
  readonly asset: AssetRef
  readonly title: string
  readonly status: 'loading' | 'ready' | 'failed'
  readonly error?: string
  readonly module?: DocumentModule
  readonly model?: DocumentModel
  readonly unsaved: boolean
  readonly undoLabel: string | null
  readonly redoLabel: string | null
  readonly saving: boolean
  readonly closing: boolean
}

export type OpenResult = 'opened' | 'refused' | 'noViewer'

export interface DocumentsStore {
  readonly tabs: readonly DocumentTab[]
  readonly activeId: string | null
  /** The tab being closed: one close at a time. */
  readonly closingId: string | null
  /** A second call for an id that is still opening returns the running one. */
  openAsset(asset: AssetRef): Promise<OpenResult>
  activate(id: string): void
  retry(id: string): Promise<void>
  /**
   * Whether the document was written. A second call during a save returns the running one; a save
   * without an answer is given up after `SAVE_LIMIT_MS`.
   */
  save(id: string): Promise<boolean>
  closeTab(id: string): Promise<boolean>
  /** For a project switch, which has asked already. */
  closeAll(): Promise<void>
  /** Whether the entry belongs to the tab being closed (`LeaveDeps.closes`). */
  closesEntry(entry: UnsavedEntry): boolean
}

export const SAVE_LIMIT_MS = 10_000
export const DISPOSE_LIMIT_MS = 2000
/** A close waits this long for a running save before it asks. */
const SAVE_WAIT_MS = 3000

/** One unsaved part of a tab: listed by the host (`entry`), or by somebody else (`listedAs`). */
interface Mark {
  listedAs?: string
  discard?: () => void
  entry?: UnsavedEntry
}

/**
 * One opening of a tab. Late results hold on to theirs, so a closed or replaced opening cannot
 * reach the one that has its id now.
 */
interface Opening {
  readonly id: string
  readonly file: string
  save: Promise<boolean> | null
  readonly marks: Map<string, Mark>
}

/** What a question is about: a listed entry, or a mark that has nothing in the list. */
type Pending = UnsavedEntry | Mark

function report(error: unknown): void {
  services().report(toDiagnostic(error))
}

function say(message: string): void {
  services().report({ code: null, message, help: null })
}

function show(model: DocumentModel | undefined, shown: boolean): void {
  try {
    model?.setShown?.(shown)
  } catch (error) {
    report(error)
  }
}

function waitAtMost(done: Promise<unknown>, ms: number): Promise<void> {
  return new Promise((resolve) => {
    const timer = setTimeout(resolve, ms)
    void done.finally(() => {
      clearTimeout(timer)
      resolve()
    })
  })
}

/** Disposes the tabs' models together, within one bound. */
function disposeAll(tabs: readonly DocumentTab[]): Promise<void> {
  const waiting = new Set<DocumentTab>()
  const all = tabs.map((tab) => {
    waiting.add(tab)
    return (async () => tab.model?.dispose())().catch(report).finally(() => waiting.delete(tab))
  })
  return new Promise((resolve) => {
    const timer = setTimeout(() => {
      for (const tab of waiting) say(`${tab.title} did not close cleanly.`)
      resolve()
    }, DISPOSE_LIMIT_MS)
    void Promise.all(all).then(() => {
      clearTimeout(timer)
      resolve()
    })
  })
}

export function createDocuments(kinds: readonly DocumentKind[], unsaved: UnsavedList = unsavedList) {
  return createStore<DocumentsStore>()((set, get) => {
    const live = new Map<string, Opening>()
    const opens = new Map<string, Promise<OpenResult>>()
    /** Moves with each `closeAll`, which ends what was under way before it. */
    let generation = 0
    let closingAll: Promise<void> | null = null

    const tabOf = (id: string): DocumentTab | undefined => get().tabs.find((tab) => tab.id === id)
    const isLive = (opening: Opening): boolean => live.get(opening.id) === opening

    const patchTab = (id: string, patch: Partial<DocumentTab>): void => {
      set((state) => ({ tabs: state.tabs.map((tab) => (tab.id === id ? { ...tab, ...patch } : tab)) }))
    }

    const begin = (id: string, file: string): Opening => {
      const opening: Opening = { id, file, save: null, marks: new Map() }
      live.set(id, opening)
      return opening
    }

    const unlist = (mark: Mark | undefined): void => {
      if (mark?.entry !== undefined) unsaved.delete(mark.entry.key)
    }

    /** Ends an opening and takes its entries off the list. */
    const drop = (opening: Opening | undefined): void => {
      if (opening === undefined || !isLive(opening)) return
      live.delete(opening.id)
      opening.marks.forEach(unlist)
      opening.marks.clear()
    }

    const showMarks = (opening: Opening): void => {
      const marked = opening.marks.size > 0
      if (tabOf(opening.id)?.unsaved !== marked) patchTab(opening.id, { unsaved: marked })
    }

    const clearMark = (opening: Opening, part: string): void => {
      unlist(opening.marks.get(part))
      opening.marks.delete(part)
      showMarks(opening)
    }

    /** A new entry each time a part is listed: an answer given earlier must not cover later edits. */
    const listMark = (opening: Opening, part: string, discard: () => void): void => {
      const held = opening.marks.get(part)
      if (held?.entry !== undefined) {
        held.discard = discard
        return
      }
      const mark: Mark = { discard }
      mark.entry = {
        key: part === '' ? `tab:${opening.id}` : `tab:${opening.id}#${part}`,
        label: part === '' ? opening.file : `${opening.file} (${part})`,
        discard: () => {
          if (opening.marks.get(part) !== mark) return
          mark.discard!()
          // `discard` may have marked the part anew.
          if (opening.marks.get(part) === mark) clearMark(opening, part)
        },
      }
      opening.marks.set(part, mark)
      unsaved.set(mark.entry)
    }

    const hostFor = (opening: Opening): DocumentHost => ({
      tabId: opening.id,
      setHistory: ({ undo, redo }) => {
        const tab = tabOf(opening.id)
        if (!isLive(opening) || tab === undefined) return
        if (tab.undoLabel === undo && tab.redoLabel === redo) return
        patchTab(opening.id, { undoLabel: undo, redoLabel: redo })
      },
      setUnsaved: (marked: boolean, how?: (() => void) | { listedAs: string }, part = '') => {
        if (!isLive(opening)) return
        if (!marked || how === undefined) return clearMark(opening, part)
        if (typeof how === 'function') {
          listMark(opening, part, how)
        } else if (opening.marks.get(part)?.listedAs !== how.listedAs) {
          unlist(opening.marks.get(part))
          opening.marks.set(part, { listedAs: how.listedAs })
        }
        showMarks(opening)
      },
    })

    const load = async (opening: Opening): Promise<void> => {
      const { id } = opening
      const tab = tabOf(id)
      if (tab === undefined) return
      try {
        const module = await tab.kind.load()
        if (!isLive(opening)) return
        const model = module.createModel(tab.asset, hostFor(opening))
        patchTab(id, { status: 'ready', module, model })
        show(model, get().activeId === id)
      } catch (error) {
        if (!isLive(opening)) return
        patchTab(id, { status: 'failed', error: toDiagnostic(error).message })
      }
    }

    const activate = (id: string): void => {
      const next = tabOf(id)
      const { activeId } = get()
      if (next === undefined || activeId === id) return
      const previous = activeId === null ? undefined : tabOf(activeId)
      set({ activeId: id })
      show(previous?.model, false)
      show(next.model, true)
    }

    const save = (opening: Opening): Promise<boolean> => {
      if (opening.save !== null) return opening.save
      const tab = tabOf(opening.id)
      const model = tab?.model
      if (tab === undefined || model?.save === undefined) return Promise.resolve(false)
      patchTab(opening.id, { saving: true })
      const run = new Promise<boolean>((resolve) => {
        let over = false
        /** False once the save was given up: a late answer then changes nothing. */
        const finish = (saved: boolean): boolean => {
          if (over) return false
          over = true
          clearTimeout(timer)
          opening.save = null
          if (isLive(opening)) patchTab(opening.id, { saving: false })
          resolve(saved)
          return true
        }
        const timer = setTimeout(() => {
          if (isLive(opening)) say(`Saving ${tab.title} is taking too long. Try again.`)
          finish(false)
        }, SAVE_LIMIT_MS)
        void (async () => model.save!())().then(
          (result) => {
            if (finish(result.saved) && !result.saved) say(result.why)
          },
          (error) => {
            if (finish(false)) report(error)
          },
        )
      })
      opening.save = run
      return run
    }

    const pendingOf = (opening: Opening): Pending[] => {
      const listed = new Map(unsaved.entries().map((entry) => [entry.key, entry]))
      const pending = [...opening.marks.values()].map(
        (mark) => listed.get(mark.listedAs ?? mark.entry!.key) ?? mark,
      )
      return [...new Set(pending)]
    }

    /**
     * Asks about the opening's unsaved work until each piece is saved or in `discards`, and throws
     * nothing away itself; false: the person keeps the tab. Returns early for an ended opening.
     */
    const ask = async (opening: Opening, discards: Set<Pending>): Promise<boolean> => {
      for (;;) {
        const tab = tabOf(opening.id)
        if (!isLive(opening) || tab === undefined) return true
        const pending = pendingOf(opening).filter((item) => !discards.has(item))
        if (pending.length === 0) return true
        const answer = await services().choose({
          title: `Save changes to ${tab.title}?`,
          message: 'Your changes are lost if you do not save them.',
          buttons: [
            ...(tab.model?.save ? [{ id: 'save', label: 'Save' }] : []),
            { id: 'discard', label: 'Discard' },
            { id: 'cancel', label: 'Cancel' },
          ],
          cancel: 'cancel',
        })
        if (answer === 'discard') {
          for (const item of pending) discards.add(item)
        } else if (answer !== 'save' || (isLive(opening) && !(await save(opening)))) {
          return false
        }
      }
    }

    const runDiscards = async (discards: ReadonlySet<Pending>): Promise<boolean> => {
      for (const item of discards) {
        // A mark with nothing in the list has nothing to run.
        if (!('key' in item)) continue
        try {
          await item.discard()
        } catch (error) {
          report(error)
          return false
        }
      }
      return true
    }

    const closeTab = async (id: string): Promise<boolean> => {
      const opening = live.get(id)
      if (opening === undefined || get().closingId !== null) return false
      const at = generation
      const stillHere = (): boolean => at === generation && isLive(opening)
      let held = true
      set({ closingId: id })
      patchTab(id, { closing: true })
      try {
        if (opening.save !== null) await waitAtMost(opening.save, SAVE_WAIT_MS)
        if (!stillHere()) return false
        const discards = new Set<Pending>()
        if (!(await ask(opening, discards)) || !stillHere()) return false
        if (!(await runDiscards(discards)) || !stillHere()) return false
        if (!(await services().confirmLeave('view')) || !stillHere()) return false
        const { tabs, activeId } = get()
        const at = tabs.findIndex((other) => other.id === id)
        const closed = tabs[at]!
        const rest = tabs.filter((other) => other.id !== id)
        drop(opening)
        held = false
        set({ tabs: rest, closingId: null, ...(activeId === id && { activeId: null }) })
        const neighbour = rest[Math.min(at, rest.length - 1)]
        if (activeId === id && neighbour !== undefined) activate(neighbour.id)
        await disposeAll([closed])
        return true
      } catch (error) {
        report(error)
        return false
      } finally {
        // After a `closeAll` the claim may be somebody else's.
        if (held && at === generation) {
          patchTab(id, { closing: false })
          set({ closingId: null })
        }
      }
    }

    const open = async (asset: AssetRef, kind: DocumentKind, id: string): Promise<OpenResult> => {
      const at = generation
      /** The tab a single kind has to give up. */
      const occupant = (): Opening | undefined => {
        const tab = kind.single ? get().tabs.find((other) => other.kind.id === kind.id) : undefined
        return tab && live.get(tab.id)
      }
      // What was answered with Discard runs only once nothing can refuse the replacement any more.
      const discards = new Map<Opening, Set<Pending>>()
      const askAbout = (opening: Opening): Promise<boolean> => {
        const held = discards.get(opening) ?? new Set<Pending>()
        discards.set(opening, held)
        return ask(opening, held)
      }
      try {
        const first = occupant()
        if (first && !(await askAbout(first))) return 'refused'
        if (at !== generation) return 'refused'
        if (kind.beforeOpen && !(await kind.beforeOpen(asset))) return 'refused'
        for (;;) {
          if (at !== generation) return 'refused'
          const now = occupant()
          if (now === undefined) break
          if (!(await askAbout(now))) return 'refused'
          if (at !== generation) return 'refused'
          if (occupant() !== now) continue
          if (!(await runDiscards(discards.get(now)!))) return 'refused'
          if (at !== generation) return 'refused'
          if (occupant() === now) break
        }
      } catch (error) {
        report(error)
        return 'refused'
      }
      const now = occupant()
      const replaced = now && tabOf(now.id)
      const tab: DocumentTab = {
        id,
        kind,
        asset,
        title: kind.title?.(asset) ?? asset.name,
        status: 'loading',
        unsaved: false,
        undoLabel: null,
        redoLabel: null,
        saving: false,
        closing: false,
      }
      if (replaced === undefined) {
        set((state) => ({ tabs: [...state.tabs, tab] }))
      } else {
        show(replaced.model, false)
        drop(now)
        set((state) => ({
          tabs: state.tabs.map((other) => (other.id === replaced.id ? tab : other)),
          activeId: state.activeId === replaced.id ? id : state.activeId,
        }))
      }
      const opening = begin(id, asset.file)
      activate(id)
      if (replaced !== undefined) void disposeAll([replaced])
      await load(opening)
      return at === generation ? 'opened' : 'refused'
    }

    return {
      tabs: [],
      activeId: null,
      closingId: null,
      openAsset: (asset) => {
        if (closingAll !== null) return Promise.resolve('refused')
        const kind = kindFor(asset, kinds)
        if (kind === null) return Promise.resolve('noViewer')
        const id = `${kind.id}:${draftKey(asset.file)}`
        if (tabOf(id) !== undefined) {
          activate(id)
          return Promise.resolve('opened')
        }
        const running = opens.get(id)
        if (running !== undefined) return running
        const run: Promise<OpenResult> = open(asset, kind, id).finally(() => {
          if (opens.get(id) === run) opens.delete(id)
        })
        opens.set(id, run)
        return run
      },
      activate,
      retry: async (id) => {
        const tab = tabOf(id)
        if (tab?.status !== 'failed') return
        drop(live.get(id))
        const opening = begin(id, tab.asset.file)
        patchTab(id, {
          status: 'loading',
          error: undefined,
          module: undefined,
          model: undefined,
          unsaved: false,
          undoLabel: null,
          redoLabel: null,
          saving: false,
        })
        if (tab.model !== undefined) await disposeAll([tab])
        if (isLive(opening)) await load(opening)
      },
      save: (id) => {
        const opening = live.get(id)
        return opening ? save(opening) : Promise.resolve(false)
      },
      closeTab,
      closeAll: () => {
        if (closingAll !== null) return closingAll
        generation += 1
        opens.clear()
        const { tabs } = get()
        for (const opening of [...live.values()]) drop(opening)
        set({ tabs: [], activeId: null, closingId: null })
        closingAll = disposeAll(tabs).finally(() => {
          closingAll = null
        })
        return closingAll
      },
      closesEntry: (entry) => {
        const { closingId } = get()
        const opening = closingId === null ? undefined : live.get(closingId)
        if (opening === undefined) return false
        return [...opening.marks.values()].some(
          (mark) => (mark.listedAs ?? mark.entry!.key) === entry.key,
        )
      },
    }
  })
}

export const documentsStore = createDocuments(DOCUMENT_KINDS)

export function useDocuments<T>(selector: (state: DocumentsStore) => T): T {
  return useStore(documentsStore, selector)
}
