// @vitest-environment jsdom
// The whole path of a document, from registering its viewer to closing its tab, with the real
// question an exit asks and a small window around the parts.

import { act } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { useStore } from 'zustand'
import { drafts } from '../../editor/systems/drafts'
import type { FileIo } from '../../editor/systems/syncedFile'
import type { ChoiceRequest } from '../../shell/choice'
import { createLeave, type Exit } from '../../shell/leave'
import { INITIAL_SESSION } from '../../shell/session'
import { unsavedList } from '../../shell/unsaved'
import type { AssetRef } from '../assets.ts'
import type { DocumentKind } from '../documents/contract.ts'
import { COMMANDS } from '../commands/commands.ts'
import { installServices } from '../services.ts'
import { Slot, SlotBoundary } from '../Slot.tsx'
import { getAppState, type AppState } from '../store/appState.ts'
import { createDocuments } from '../store/documents.ts'
import { editLock } from '../store/editLock.ts'
import { projectStore } from '../store/project.ts'
import { createNoteKind, type NoteModel } from './noteDocument.tsx'
import { notePanel } from './notePanel.tsx'

;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true

const disk = new Map<string, { text: string; mtimeMs: number }>()
let failWrites = false
let writeGate: Promise<void> | null = null
let writes = 0

const io: FileIo = {
  read: async (path) => file(path).text,
  stat: async (path) => ({ mtimeMs: file(path).mtimeMs }),
  write: async (path, text) => {
    await writeGate
    if (failWrites) throw new Error('read-only')
    writes += 1
    const mtimeMs = (disk.get(path)?.mtimeMs ?? 0) + 1
    disk.set(path, { text, mtimeMs })
    return { mtimeMs }
  },
}

function file(path: string) {
  const found = disk.get(path)
  if (found === undefined) throw new Error(`cannot find ${path} (os error 2)`)
  return found
}

const broken: DocumentKind = {
  id: 'broken',
  label: 'Broken',
  icon: 'error',
  opens: { kinds: ['broken'] },
  load: async () => ({
    createModel: () => ({ dispose: () => {} }),
    Main: () => {
      throw new Error('boom')
    },
  }),
}

let documents: ReturnType<typeof createDocuments>
let root: Root
let element: HTMLElement
let asked: ChoiceRequest[]
let answers: string[]
let reports: string[]
let leave: (exit: Exit) => Promise<boolean>
let uninstall: () => void

function Window() {
  const tabs = useStore(documents, (s) => s.tabs)
  const activeId = useStore(documents, (s) => s.activeId)
  const active = tabs.find((tab) => tab.id === activeId)
  const Main = active?.module?.Main
  return (
    <>
      {tabs.map((tab) => (
        <span key={tab.id} data-tab={tab.asset.name}>
          {tab.title}
          {tab.unsaved ? ' •' : ''}
        </span>
      ))}
      {active && Main && (
        <SlotBoundary key={active.id} name={active.title}>
          <Main model={active.model} />
        </SlotBoundary>
      )}
      <Slot name={notePanel.title} load={notePanel.load} props={{}} />
    </>
  )
}

const settle = () => act(() => vi.advanceTimersByTimeAsync(0))
const wait = (ms: number) => act(() => vi.advanceTimersByTimeAsync(ms))
const textarea = () => element.querySelector('textarea')!
const mark = (name: string) => element.querySelector(`[data-tab="${name}"]`)?.textContent

const asset = (name: string, kind = 'note'): AssetRef => ({ file: `${name}.txt`, kind, name })
const pathOf = (name: string) => `C:/game/${name}.txt`
const idOf = (name: string) => `note:${name}.txt`

async function open(name: string, kind = 'note') {
  if (!disk.has(pathOf(name))) disk.set(pathOf(name), { text: `${name} text`, mtimeMs: 1 })
  await act(() => documents.getState().openAsset(asset(name, kind)))
  await settle()
}

async function type(text: string) {
  const set = Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value')!.set!
  await act(async () => {
    set.call(textarea(), text)
    textarea().dispatchEvent(new Event('input', { bubbles: true }))
  })
}

async function click(label: string) {
  const button = [...element.querySelectorAll('button')].find((b) => b.textContent === label)!
  await act(async () => button.click())
  await settle()
}

async function close(name: string) {
  const done = documents.getState().closeTab(idOf(name))
  await settle()
  return act(() => done)
}

const save = (name: string) => act(() => documents.getState().save(idOf(name)))

beforeEach(async () => {
  vi.useFakeTimers()
  disk.clear()
  failWrites = false
  writeGate = null
  writes = 0
  asked = []
  answers = []
  reports = []
  projectStore.setState({ storedDir: 'C:/game' })
  documents = createDocuments([createNoteKind({ io }), broken])
  leave = createLeave({
    leaveField: () => 'none',
    settle: async () => 'settled',
    pending: () => false,
    refusals: () => 0,
    rejectedField: () => null,
    flush: async () => {},
    session: () => INITIAL_SESSION,
    entries: () => unsavedList.entries(),
    closes: (entry) => documents.getState().closesEntry(entry),
    terminals: () => [],
    canSave: () => false,
    scene: () => 0,
    probePlayed: async () => false,
    inPlay: () => false,
    choose: async (request) => {
      asked.push(request)
      return answers.shift() ?? 'cancel'
    },
    save: async () => ({ kind: 'cancelled' }),
    report: (message) => reports.push(message),
  })
  uninstall = installServices({
    edit: (run) => editLock.turn(run),
    play: async () => {},
    stop: async () => 'back',
    undo: async () => {},
    redo: async () => {},
    saveScene: async () => ({ kind: 'cancelled' }),
    loadScene: async () => {},
    record: () => {},
    markEdited: () => {},
    confirmLeave: (exit) => leave(exit),
    choose: async (request) => {
      asked.push(request)
      return answers.shift() ?? null
    },
    report: (problem) => reports.push(problem.message),
  })
  element = document.createElement('div')
  document.body.append(element)
  root = createRoot(element)
  act(() => root.render(<Window />))
  await settle()
})

afterEach(async () => {
  await act(() => documents.getState().closeAll())
  for (const draft of drafts.list()) drafts.discard(draft.path)
  act(() => root.unmount())
  element.remove()
  uninstall()
  vi.useRealTimers()
  vi.restoreAllMocks()
})

describe('a document from open to close', () => {
  it('keeps edits in memory until it is saved, and asks on close', async () => {
    await open('a')
    expect(textarea().value).toBe('a text')
    expect(mark('a')).toBe('a')

    await type('mine')
    expect(mark('a')).toBe('a •')
    expect(element.textContent).toContain(pathOf('a'))
    await act(async () => documents.getState().tabs[0]!.model!.setShown!(false))
    await wait(5000)
    expect(writes).toBe(0)

    answers = ['cancel']
    expect(await close('a')).toBe(false)
    expect(asked[0]!.title).toBe('Save changes to a?')
    expect(asked[0]!.buttons.map((b) => b.label)).toEqual(['Save', 'Discard', 'Cancel'])
    expect(textarea().value).toBe('mine')

    failWrites = true
    answers = ['save']
    expect(await close('a')).toBe(false)
    expect(reports.at(-1)).toContain('could not be written')
    expect(mark('a')).toBe('a •')

    failWrites = false
    expect(await save('a')).toBe(true)
    await settle()
    expect(disk.get(pathOf('a'))!.text).toBe('mine')
    expect(mark('a')).toBe('a')
    expect(unsavedList.entries()).toEqual([])

    asked = []
    expect(await close('a')).toBe(true)
    expect(asked).toEqual([])
    expect(documents.getState().tabs).toEqual([])
  })

  it('writes and closes on Save in the question, and writes nothing on Discard', async () => {
    await open('a')
    await type('kept')
    answers = ['save']
    expect(await close('a')).toBe(true)
    expect(disk.get(pathOf('a'))!.text).toBe('kept')

    await open('b')
    await type('dropped')
    answers = ['discard']
    expect(await close('b')).toBe(true)
    expect(disk.get(pathOf('b'))!.text).toBe('b text')
    expect(unsavedList.entries()).toEqual([])
    expect(writes).toBe(1)
  })

  it('is listed when the window closes', async () => {
    await open('a')
    await type('mine')
    answers = ['cancel']
    expect(await act(() => leave('close'))).toBe(false)
    expect(asked[0]!.message).toContain(pathOf('a'))
  })

  it('overwrites nothing after a change outside, until the person chooses', async () => {
    await open('a')
    await type('mine')
    disk.set(pathOf('a'), { text: 'theirs', mtimeMs: 7 })
    await wait(1000)
    expect(element.textContent).toContain('changed outside')
    expect(await save('a')).toBe(false)
    expect(reports.at(-1)).toContain('Reload or Keep mine')
    expect(disk.get(pathOf('a'))!.text).toBe('theirs')

    await click('Keep mine')
    expect(writes).toBe(0)
    expect(await save('a')).toBe(true)
    expect(disk.get(pathOf('a'))!.text).toBe('mine')

    await type('mine again')
    disk.set(pathOf('a'), { text: 'theirs again', mtimeMs: 20 })
    await wait(1000)
    await click('Reload')
    expect(textarea().value).toBe('theirs again')
    expect(mark('a')).toBe('a')
  })

  it('keeps text and undo while another tab is in front', async () => {
    await open('a')
    await type('one')
    await type('two')
    await open('b')
    expect(textarea().value).toBe('b text')
    await act(async () => documents.getState().activate(idOf('a')))
    expect(textarea().value).toBe('two')
    await click('Undo')
    expect(textarea().value).toBe('one')
    expect((documents.getState().tabs[0]!.model as NoteModel).getSnapshot().doc).toBe('one')
  })

  it('is undone and redone by the Edit commands, with its own labels', async () => {
    const command = (id: string) => COMMANDS.find((c) => c.id === id)!
    const state = (): AppState => ({ ...getAppState(), documents: documents.getState() })
    const title = (id: string) => (command(id).title as (s: AppState) => string)(state())

    await open('a')
    expect(command('edit.undo').when(state())).toBe(false)
    expect(command('edit.undo').reason!(state())).toBe('There is nothing to undo.')
    await type('one')
    expect(title('edit.undo')).toBe('Undo Typing')
    await act(async () => void command('edit.undo').run(state()))
    expect(textarea().value).toBe('a text')
    expect(title('edit.redo')).toBe('Redo Typing')
    await act(async () => void command('edit.redo').run(state()))
    expect(textarea().value).toBe('one')
    expect(command('edit.redo').when(state())).toBe(false)

    await open('x', 'broken')
    expect(command('edit.undo').reason!(state())).toBe('There is nothing to undo here.')
  })

  it('waits for a running save before it closes', async () => {
    await open('a')
    await type('mine')
    let release!: () => void
    writeGate = new Promise((resolve) => (release = resolve))
    void documents.getState().save(idOf('a'))
    const closed = documents.getState().closeTab(idOf('a'))
    await wait(100)
    expect(documents.getState().tabs).toHaveLength(1)
    release()
    await settle()
    expect(await act(() => closed)).toBe(true)
    expect(asked).toEqual([])
    expect(disk.get(pathOf('a'))!.text).toBe('mine')
  })

  it('shows Retry for a viewer that throws, and the other tab still works', async () => {
    vi.spyOn(console, 'error').mockImplementation(() => {})
    await open('a')
    await open('x', 'broken')
    expect(element.textContent).toContain('x stopped working. Your scene is not affected.')
    expect(element.textContent).toContain('boom')
    await click('Retry')
    expect(element.textContent).toContain('x stopped working')
    await act(async () => documents.getState().activate(idOf('a')))
    await type('still works')
    expect(textarea().value).toBe('still works')
  })

  it('does not undo back to the text a change outside replaced', async () => {
    await open('a')
    await type('one')
    await save('a')
    disk.set(pathOf('a'), { text: 'theirs', mtimeMs: 50 })
    await wait(1000)
    expect(textarea().value).toBe('theirs')
    expect(documents.getState().tabs[0]!.undoLabel).toBeNull()
    await click('Undo')
    expect(textarea().value).toBe('theirs')
    await save('a')
    expect(disk.get(pathOf('a'))!.text).toBe('theirs')
  })

  it('asks once when a tab with edits is closed and they are discarded', async () => {
    await open('a')
    await type('mine')
    answers = ['discard']
    expect(await close('a')).toBe(true)
    expect(asked.map((q) => q.title)).toEqual(['Save changes to a?'])
  })

  it('offers to save a deleted file again', async () => {
    await open('a')
    disk.delete(pathOf('a'))
    await wait(1000)
    expect(element.textContent).toContain('This file was deleted. Save it again?')
    await click('Keep mine')
    expect(mark('a')).toBe('a •')
    await save('a')
    await settle()
    expect(disk.get(pathOf('a'))!.text).toBe('a text')
    expect(element.textContent).not.toContain('was deleted')
  })
})
