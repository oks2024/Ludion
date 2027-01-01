import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { installProjectFiles, isMissing, type ProjectFiles } from './projectFiles.ts'
import { createWatchedFile, FileError, type WatchedFile } from './watchedFile.ts'

const disk = new Map<string, { text: string; stamp: number }>()
let clock = 0
let refusal: string | null = null
let calls = 0
/** Reads that wait for the test to let them through. */
let held: (() => void)[] | null = null

const write = (name: string, text: string) => disk.set(name, { text, stamp: ++clock })

function get(name: string) {
  const file = disk.get(name)
  if (refusal) throw refusal
  if (!file) throw new Error(`cannot read ${name} (os error 2)`)
  return file
}

const read = async (name: string) => {
  calls++
  const { text } = get(name)
  const waiting = held
  if (waiting) await new Promise<void>((done) => waiting.push(done))
  return text
}

const files: ProjectFiles = {
  readText: read,
  readPicture: read,
  stamp: async (name) => {
    calls++
    return get(name).stamp
  },
  list: async () => [],
}

/** A document naming a picture; the word "broken" is a mistake on line 3. */
async function load(text: string, from: ProjectFiles) {
  if (text === 'broken') throw new FileError('Mend it.', { line: 3, detail: 'Torn.' })
  return { text, picture: await from.readPicture('a.png') }
}

const tick = (ms = 0) => vi.advanceTimersByTimeAsync(ms)

let undo: () => void
let open: WatchedFile<unknown>[] = []

async function watched() {
  const file = createWatchedFile({ file: 'a.yaml', load })
  open.push(file)
  file.setShown(true)
  await tick()
  return file
}

beforeEach(() => {
  vi.useFakeTimers()
  disk.clear()
  calls = 0
  held = null
  refusal = null
  write('a.yaml', 'one')
  write('a.png', 'red')
  undo = installProjectFiles(files)
})

afterEach(() => {
  for (const file of open) file.dispose()
  open = []
  undo()
  vi.useRealTimers()
})

describe('createWatchedFile', () => {
  it('keeps the last good document while the file is broken', async () => {
    const file = await watched()
    const good = file.getSnapshot().doc
    expect(file.getSnapshot()).toMatchObject({ doc: { text: 'one' }, problem: null })

    write('a.yaml', 'broken')
    await tick(1000)
    expect(file.getSnapshot().doc).toBe(good)
    expect(file.getSnapshot().problem).toEqual({
      message: 'Mend it.',
      file: 'a.yaml',
      line: 3,
      detail: 'Torn.',
    })

    write('a.yaml', 'two')
    await tick(1000)
    expect(file.getSnapshot()).toMatchObject({ doc: { text: 'two' }, problem: null })
  })

  it('says that a file is gone, and reads it again when it is back', async () => {
    const file = await watched()
    disk.delete('a.yaml')
    await tick(1000)
    expect(file.getSnapshot().doc?.text).toBe('one')
    expect(file.getSnapshot().problem?.message).toBe(
      'The file a.yaml is gone. Put it back, or close this tab.',
    )
    write('a.yaml', 'one')
    await tick(1000)
    expect(file.getSnapshot().problem).toBeNull()
  })

  it("shows a refusal in its own words, not as a file that is gone", async () => {
    refusal = 'Open a project first.'
    const file = await watched()
    expect(file.getSnapshot().problem?.message).toBe('Open a project first.')
  })

  it('keeps the first stamp of a file read twice in one load', async () => {
    const seenTexts: string[] = []
    const file = createWatchedFile({
      file: 'a.yaml',
      load: async (_, from) => {
        const first = await from.readText('a.png')
        if (first === 'red') write('a.png', 'blue')
        seenTexts.push(await from.readText('a.png'))
        return first
      },
    })
    open.push(file)
    await tick()
    file.setShown(true)
    await tick()
    expect(file.getSnapshot().doc).toBe('blue')
  })

  it('tells a missing file from other failures', () => {
    for (const text of ['no (os error 2)', 'os error 3', 'ENOENT: a']) {
      expect(isMissing(text), text).toBe(true)
    }
    for (const text of ['locked (os error 32)', 'os error 23', 'Open a project first.']) {
      expect(isMissing(new Error(text)), text).toBe(false)
    }
  })

  it('follows the picture it reads', async () => {
    const file = await watched()
    write('a.png', 'blue')
    await tick(1000)
    expect(file.getSnapshot().doc?.picture).toBe('blue')
  })

  it('loads once a missing picture appears', async () => {
    disk.delete('a.png')
    const file = await watched()
    expect(file.getSnapshot()).toMatchObject({ doc: null, loading: false })
    expect(file.getSnapshot().problem?.file).toBe('a.png')
    write('a.png', 'red')
    await tick(1000)
    expect(file.getSnapshot()).toMatchObject({ doc: { picture: 'red' }, problem: null })
  })

  it('publishes nothing while nothing changes', async () => {
    const file = await watched()
    const before = file.getSnapshot()
    const listener = vi.fn()
    file.watch(listener)
    await tick(3000)
    expect(listener).not.toHaveBeenCalled()
    expect(file.getSnapshot()).toBe(before)
  })

  it('drops a slow old load that ends after a newer one', async () => {
    held = []
    const file = createWatchedFile({ file: 'a.yaml', load })
    open.push(file)
    await tick()
    const old = held
    held = null
    write('a.yaml', 'two')
    file.reload()
    await tick()
    expect(file.getSnapshot().doc?.text).toBe('two')
    old[0]()
    await tick()
    expect(file.getSnapshot().doc?.text).toBe('two')
  })

  it('makes no call while hidden', async () => {
    const file = await watched()
    file.setShown(false)
    calls = 0
    write('a.yaml', 'two')
    await tick(5000)
    expect(calls).toBe(0)
    file.setShown(true)
    await tick()
    expect(file.getSnapshot().doc?.text).toBe('two')
  })

  it('makes one timer when shown twice', async () => {
    const file = await watched()
    file.setShown(true)
    expect(vi.getTimerCount()).toBe(1)
  })

  it('publishes nothing when disposed during a load', async () => {
    held = []
    const file = createWatchedFile({ file: 'a.yaml', load })
    const listener = vi.fn()
    file.watch(listener)
    file.setShown(true)
    await tick()
    file.dispose()
    const waiting = held
    held = null
    waiting[0]()
    await tick()
    expect(listener).not.toHaveBeenCalled()
    expect(file.getSnapshot().loading).toBe(true)
    expect(vi.getTimerCount()).toBe(0)
  })
})
