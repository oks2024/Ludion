import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { DraftStore } from '../../editor/systems/drafts'
import type { FileIo } from '../../editor/systems/syncedFile'
import { UnsavedList } from '../../shell/unsaved'
import { installServices, type EditorServices } from '../services.ts'
import { createDocuments, SAVE_LIMIT_MS } from '../store/documents.ts'
import type { DocumentKind } from './contract.ts'
import { createFileModel, type FileModel, type FileModelOptions } from './fileModel.ts'

const PATH = 'C:/game/a.txt'

let disk: { text: string; mtimeMs: number } | null
let onWrite: () => void
/** As the host words a missing file. */
const missing = () => new Error('The system cannot find the file specified. (os error 2)')
const io: FileIo = {
  read: async () => {
    if (disk === null) throw missing()
    return disk.text
  },
  stat: async () => {
    if (disk === null) throw missing()
    return { mtimeMs: disk.mtimeMs }
  },
  write: async (_path, text) => {
    onWrite()
    disk = { text, mtimeMs: (disk?.mtimeMs ?? 0) + 1 }
    return { mtimeMs: disk.mtimeMs }
  },
}

let drafts: DraftStore
const marks: unknown[][] = []
const host = {
  tabId: 't',
  setUnsaved: (...mark: unknown[]) => void marks.push(mark),
  setHistory: () => {},
}
const settle = () => vi.advanceTimersByTimeAsync(0)

const model = (options: Partial<FileModelOptions<string>> = {}) =>
  createFileModel<string>({
    path: PATH,
    host,
    parse: (text) => {
      if (text.startsWith('!')) throw new Error('not a note')
      return text
    },
    source: (doc) => doc,
    io,
    drafts,
    ...options,
  })

beforeEach(() => {
  vi.useFakeTimers()
  disk = { text: 'first', mtimeMs: 1 }
  onWrite = () => {}
  drafts = new DraftStore(new UnsavedList())
  marks.length = 0
})

afterEach(() => {
  vi.useRealTimers()
})

describe('createFileModel', () => {
  it('does not open a file it cannot read as an empty document, and tries again', async () => {
    disk = null
    const file = model()
    await settle()
    expect(file.getSnapshot()).toMatchObject({ doc: null, loadError: expect.any(String) })
    file.edit('over it')
    expect(drafts.list()).toEqual([])
    expect(await file.save()).toMatchObject({ saved: false })

    disk = { text: 'there now', mtimeMs: 2 }
    file.setShown(true)
    await settle()
    expect(file.getSnapshot()).toMatchObject({ doc: 'there now', loadError: null })
    file.dispose()
  })

  it('keeps the last good document and refuses edits while the text does not parse', async () => {
    const file = model()
    await settle()
    disk = { text: '!broken', mtimeMs: 2 }
    file.setShown(true)
    await settle()
    expect(file.getSnapshot()).toMatchObject({ doc: 'first', loadError: expect.any(String) })
    file.edit('over it')
    expect(drafts.list()).toEqual([])

    disk = { text: 'good', mtimeMs: 3 }
    await vi.advanceTimersByTimeAsync(1000)
    expect(file.getSnapshot()).toMatchObject({ doc: 'good', loadError: null })
    file.dispose()
  })

  it('polls only while shown', async () => {
    const file = model()
    await settle()
    disk = { text: 'second', mtimeMs: 2 }
    await vi.advanceTimersByTimeAsync(5000)
    expect(file.getSnapshot().doc).toBe('first')
    file.setShown(true)
    await settle()
    expect(file.getSnapshot().doc).toBe('second')
    file.dispose()
  })

  it('opens a draft as unsaved and says so', async () => {
    const first = model()
    await settle()
    first.edit('never saved')
    first.dispose()

    const again = model()
    await settle()
    expect(again.getSnapshot()).toMatchObject({ doc: 'never saved', phase: 'dirty', restored: true })
    expect(marks.at(-1)).toEqual([true, { listedAs: 'draft:c:/game/a.txt' }, undefined])
    expect(await again.save()).toEqual({ saved: true })
    expect(again.getSnapshot()).toMatchObject({ phase: 'clean', restored: false })
    expect(marks.at(-1)).toEqual([false, undefined, undefined])
    again.dispose()
  })

  it('counts a save as done when an edit came during the write, and stays unsaved', async () => {
    const file = model()
    await settle()
    file.edit('one')
    onWrite = () => file.edit('two')
    expect(await file.save()).toEqual({ saved: true })
    expect(disk!.text).toBe('one')
    expect(file.getSnapshot()).toMatchObject({ doc: 'two', phase: 'dirty' })
    file.dispose()
  })

  it('reports a failing afterWrite without failing the save, and skips it when nothing is written', async () => {
    const report = vi.fn()
    const uninstall = installServices({ report } as unknown as EditorServices)
    const afterWrite = vi.fn(() => {
      throw new Error('follow-up')
    })
    const file = model({ afterWrite })
    await settle()
    expect(await file.save()).toEqual({ saved: true })
    expect(afterWrite).not.toHaveBeenCalled()
    file.edit('one')
    expect(await file.save()).toEqual({ saved: true })
    expect(report).toHaveBeenCalledWith(expect.objectContaining({ message: 'follow-up' }))
    file.dispose()
    uninstall()
  })

  it('marks under its part', async () => {
    const file = model({ part: 'palette' })
    await settle()
    file.edit('one')
    expect(marks.at(-1)).toEqual([true, { listedAs: 'draft:c:/game/a.txt' }, 'palette'])
    file.dispose()
  })

  it('says when the disk replaced the document: outside change, Reload, Discard', async () => {
    const seen: (string | null)[] = []
    const file = model({ onReplaced: () => seen.push(file.getSnapshot().doc) })
    await settle()
    file.setShown(true)
    await settle()
    expect(seen).toEqual([])

    disk = { text: 'outside', mtimeMs: 2 }
    await vi.advanceTimersByTimeAsync(1000)
    file.edit('mine')
    disk = { text: 'theirs', mtimeMs: 3 }
    await vi.advanceTimersByTimeAsync(1000)
    expect(seen).toEqual(['outside'])
    file.reload()
    file.edit('mine again')
    drafts.discard(PATH)
    await settle()
    expect(seen).toEqual(['outside', 'theirs', 'theirs'])
    file.dispose()
  })

  it('does not wait for an afterWrite that never answers', async () => {
    const file = model({ afterWrite: () => new Promise<void>(() => {}) })
    await settle()
    file.edit('one')
    expect(await file.save()).toEqual({ saved: true })
    file.edit('two')
    expect(await file.save()).toEqual({ saved: true })
    expect(disk!.text).toBe('two')
    file.dispose()
  })

  it('says a file was deleted, and writes it again only after Keep mine', async () => {
    const file = model()
    await settle()
    disk = null
    expect(await file.save()).toMatchObject({ saved: false, why: expect.stringContaining('deleted') })
    expect(file.getSnapshot()).toMatchObject({ deleted: true, saveError: null })
    file.edit('mine')
    expect(await file.save()).toMatchObject({ saved: false, why: expect.stringContaining('deleted') })
    expect(disk).toBeNull()
    expect(file.getSnapshot().saveError).toBeNull()

    file.keepMine()
    expect(await file.save()).toEqual({ saved: true })
    expect(disk!.text).toBe('mine')
    expect(file.getSnapshot()).toMatchObject({ deleted: false, phase: 'clean' })
    file.dispose()
  })

  it('writes an unedited deleted file again after Keep mine', async () => {
    const file = model()
    await settle()
    file.setShown(true)
    disk = null
    await vi.advanceTimersByTimeAsync(1000)
    expect(file.getSnapshot()).toMatchObject({ deleted: true, phase: 'clean' })
    file.keepMine()
    expect(file.getSnapshot().phase).toBe('dirty')
    expect(await file.save()).toEqual({ saved: true })
    expect(disk!.text).toBe('first')
    file.dispose()
  })

  it('treats a file that came back as changed outside', async () => {
    const file = model()
    await settle()
    file.setShown(true)
    file.edit('mine')
    disk = null
    await vi.advanceTimersByTimeAsync(1000)
    file.keepMine()
    disk = { text: 'back', mtimeMs: 9 }
    await vi.advanceTimersByTimeAsync(1000)
    expect(file.getSnapshot()).toMatchObject({ deleted: false, phase: 'conflict' })
    expect(await file.save()).toMatchObject({ saved: false })
    expect(disk.text).toBe('back')
    file.dispose()
  })

  it('leaves other stat errors as they are', async () => {
    const file = model({
      io: {
        ...io,
        stat: async () => {
          if (disk!.mtimeMs > 1) throw new Error('Access is denied. (os error 5)')
          return { mtimeMs: disk!.mtimeMs }
        },
      },
    })
    await settle()
    file.edit('mine')
    disk = { text: 'first', mtimeMs: 2 }
    expect(await file.save()).toMatchObject({ saved: false, why: expect.stringContaining('os error 5') })
    expect(file.getSnapshot().deleted).toBe(false)
    file.dispose()
  })
})

describe('a save that was given up and lands late', () => {
  const asset = { file: 'a.txt', kind: 'note', name: 'a' }
  const id = 'note:a.txt'
  let uninstall: () => void

  beforeEach(() => {
    uninstall = installServices({
      report: () => {},
      choose: async () => 'discard',
      confirmLeave: async () => true,
    } as unknown as EditorServices)
  })
  afterEach(() => uninstall())

  /** A tab over the file whose first write lands only at `release`. */
  async function open() {
    let release!: () => void
    const gate = new Promise<void>((resolve) => (release = resolve))
    let writes = 0
    const held: FileIo = {
      ...io,
      write: async (path, text) => {
        if (writes++ === 0) await gate
        return io.write(path, text)
      },
    }
    const unsaved = new UnsavedList()
    drafts = new DraftStore(unsaved)
    let file!: FileModel<string>
    const kind: DocumentKind = {
      id: 'note',
      label: 'Note',
      icon: 'code',
      opens: { kinds: ['note'] },
      load: async () => ({
        createModel: (_asset, tabHost) => (file = model({ io: held, host: tabHost })),
        Main: () => null,
      }),
    }
    const docs = createDocuments([kind], unsaved)
    /** Every moment the tab called itself saved while the disk held another text. */
    const lies: string[] = []
    const check = () => {
      const tab = docs.getState().tabs[0]
      const doc = file?.getSnapshot().doc
      if (tab && !tab.unsaved && doc != null && doc !== disk!.text) lies.push(`${disk!.text} / ${doc}`)
    }
    docs.subscribe(check)
    const reopen = async () => {
      await docs.getState().openAsset(asset)
      await settle()
    }
    await reopen()
    return { docs, release, reopen, check, lies, file: () => file }
  }

  const giveUp = async (saved: Promise<boolean>) => {
    await vi.advanceTimersByTimeAsync(SAVE_LIMIT_MS)
    expect(await saved).toBe(false)
  }

  it.each([
    ['answers', false],
    ['is given up too', true],
  ])('is followed by the newer save, which %s', async (_name, secondGivenUp) => {
    const { docs, release, check, lies, file } = await open()
    file().edit('one')
    await giveUp(docs.getState().save(id))
    file().edit('two')
    const second = docs.getState().save(id)
    if (secondGivenUp) await giveUp(second)
    check()
    release()
    await settle()
    check()
    expect(await second).toBe(!secondGivenUp)
    expect(disk!.text).toBe('two')
    expect(docs.getState().tabs[0]?.unsaved).toBe(false)
    expect(lies).toEqual([])
  })

  it('shows what is on disk in a tab opened again after Discard', async () => {
    const { docs, release, reopen, file } = await open()
    file().edit('one')
    await giveUp(docs.getState().save(id))
    expect(await docs.getState().closeTab(id)).toBe(true)
    await reopen()
    release()
    await settle()
    expect(disk!.text).toBe('one')
    expect(file().getSnapshot()).toMatchObject({ doc: 'one', phase: 'clean' })
    expect(docs.getState().tabs[0]?.unsaved).toBe(false)
  })
})
