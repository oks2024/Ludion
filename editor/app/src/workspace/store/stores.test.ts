import { describe, expect, it, vi } from 'vitest'
import type { UndoEntry } from '../../editor/undo'
import { createCommandsStore } from './commands.ts'
import { createPanelsStore, DEFAULT_LAYOUT, panelsKey, parsePanels } from './panels.ts'
import { createProjectStore } from './project.ts'
import { createSceneStore, selectDirty } from './scene.ts'
import { createSessionStore } from './session.ts'
import { createUndoStore } from './undo.ts'
import { labelOf } from './undoLabel.ts'
import { watch } from './watch.ts'

const entity = (index: number) => ({ index, generation: 0 })
const set = (index: number, component: string): UndoEntry => ({
  kind: 'set',
  entity: entity(index),
  component,
  before: {},
  after: {},
})
const destroy = (index: number): UndoEntry => ({ kind: 'destroy', entity: entity(index), components: {} })

describe('labelOf', () => {
  it('says what a step did', () => {
    expect(labelOf([set(1, 'Mesh')])).toBe('Change Mesh')
    expect(labelOf([set(1, 'Transform')])).toBe('Move object')
    expect(labelOf([set(1, 'Transform'), set(2, 'Transform')])).toBe('Move 2 objects')
    expect(labelOf([{ kind: 'spawn', entity: entity(1), components: {} }])).toBe('Add object')
    expect(labelOf([destroy(1), destroy(2), destroy(3)])).toBe('Delete 3 objects')
    expect(labelOf([{ kind: 'reparent', entity: entity(1), before: null, after: entity(2) }, set(1, 'Transform')])).toBe(
      'Change parent',
    )
    expect(labelOf([set(1, 'Mesh'), set(1, 'Name')])).toBe('Change object')
    expect(labelOf([])).toBe('')
  })
})

describe('the undo store', () => {
  it('mirrors the history', () => {
    const store = createUndoStore()
    store.getState().push(set(1, 'Mesh'))
    expect(store.getState()).toMatchObject({ canUndo: true, undoLabel: 'Change Mesh', canRedo: false })
    const group = store.getState().history.popUndo()!
    store.getState().history.pushRedo(group)
    store.getState().sync()
    expect(store.getState()).toMatchObject({ canUndo: false, canRedo: true, redoLabel: 'Change Mesh' })
    store.getState().clear()
    expect(store.getState()).toMatchObject({ canRedo: false, redoLabel: '' })
  })
})

describe('parsePanels', () => {
  it('takes each field on its own, and the default for one that is not usable', () => {
    expect(parsePanels('broken{')).toEqual(DEFAULT_LAYOUT)
    expect(parsePanels(null)).toEqual(DEFAULT_LAYOUT)
    const parsed = parsePanels(
      '{"leftWidth":"wide","rightWidth":9999,"bottomHeight":300,"leftHidden":true,"rightHidden":1,"bottomPanel":"gone","rightTab":7}',
    )
    expect(parsed).toEqual({
      ...DEFAULT_LAYOUT,
      bottomHeight: 300,
      leftHidden: true,
      bottomPanel: 'gone',
    })
    expect(parsePanels('{"leftWidth":NaN}')).toEqual(DEFAULT_LAYOUT)
  })

  it('remembers a layout per project', () => {
    const held = new Map<string, string>()
    globalThis.localStorage = {
      getItem: (key: string) => held.get(key) ?? null,
      setItem: (key: string, value: string) => void held.set(key, value),
    } as Storage
    try {
      const store = createPanelsStore()
      store.getState().resize('left', 300)
      expect(held.size).toBe(0)
      store.getState().open('C:/game')
      store.getState().resize('left', 10_000)
      store.getState().toggle('bottom')
      expect(parsePanels(held.get(panelsKey('C:/game'))!)).toMatchObject({
        leftWidth: 620,
        bottomHidden: true,
      })
      store.getState().open('C:/other')
      expect(store.getState().leftWidth).toBe(DEFAULT_LAYOUT.leftWidth)
    } finally {
      delete (globalThis as { localStorage?: Storage }).localStorage
    }
  })
})

describe('the project store', () => {
  const storage = () => ({
    readDir: () => '',
    writeDir: vi.fn(),
    recents: async () => [],
    opened: vi.fn(async () => []),
    forget: async () => [],
  })

  it('stores a folder inside the repo as relative and lists it as absolute', async () => {
    const fake = storage()
    const store = createProjectStore(fake)
    store.getState().setRepoRoot('C:/repo')
    await store.getState().commit('C:/repo/games/one')
    expect(fake.writeDir).toHaveBeenLastCalledWith('games/one')
    expect(fake.opened).toHaveBeenLastCalledWith('C:/repo/games/one')
    await store.getState().commit('C:/elsewhere/two')
    expect(fake.writeDir).toHaveBeenLastCalledWith('C:/elsewhere/two')
    expect(fake.opened).toHaveBeenLastCalledWith('C:/elsewhere/two')
  })

  it('lists nothing when there is no absolute folder', async () => {
    const fake = storage()
    const store = createProjectStore(fake)
    await store.getState().commit('')
    expect(fake.writeDir).toHaveBeenLastCalledWith('')
    await store.getState().commit('games/one')
    expect(fake.opened).not.toHaveBeenCalled()
  })
})

describe('the other stores', () => {
  it('tell nobody when nothing changes', () => {
    const store = createSessionStore()
    let heard = 0
    watch(store, () => (heard += 1))
    store.getState().setMode('play')
    store.getState().set({ playBusy: false })
    store.getState().setNotice('undo', null)
    expect(heard).toBe(0)
    store.getState().setMode('edit')
    expect(heard).toBe(1)
  })

  it('mark the scene unsaved on an edit', () => {
    const store = createSceneStore()
    expect(selectDirty(store.getState())).toBe(false)
    store.getState().dispatch({ type: 'edit' })
    expect(selectDirty(store.getState())).toBe(true)
  })

  it('make the scene root only from the answer about the open project', async () => {
    const store = createProjectStore()
    store.getState().setRepoRoot('C:/repo')
    await store.getState().commit('C:/repo/games/one')
    expect(store.getState().projectDir()).toBe('C:/repo/games/one')
    expect(store.getState().recents).toEqual([{ path: 'C:/repo/games/one', name: 'one', opened: null }])
    store.getState().setInfo({ dir: 'C:/repo/games/one', name: 'One', defaultScene: 'scenes/a.yaml' })
    expect(store.getState().sceneRoot()).toBe('C:/repo/games/one/scenes')
    store.getState().commit('C:/repo/games/two')
    expect(store.getState().sceneRoot()).toBe('')
  })

  it('open a project although the recent list fails', async () => {
    const refuse = async () => {
      throw new Error('no list')
    }
    const warn = vi.spyOn(console, 'warn').mockImplementation(() => {})
    const held = [{ path: 'C:/old', name: 'old', opened: 1 }]
    const store = createProjectStore({
      readDir: () => '',
      writeDir: () => {},
      recents: async () => held,
      opened: refuse,
      forget: refuse,
    })
    await store.getState().commit('C:/new')
    await store.getState().forgetRecent('C:/old')
    expect(store.getState().projectDir()).toBe('C:/new')
    expect(store.getState().recents).toBe(held)
    warn.mockRestore()
  })

  it('forget a recent project', async () => {
    const store = createProjectStore()
    await store.getState().commit('C:/a')
    await store.getState().commit('C:/b')
    await store.getState().forgetRecent('c:/A')
    expect(store.getState().recents.map((r) => r.path)).toEqual(['C:/b'])
  })

  it('keeps the latest eight commands', () => {
    const store = createCommandsStore()
    for (const n of [1, 2, 3, 4, 5, 6, 7, 8, 9, 3]) store.getState().ran(`c${n}`)
    expect(store.getState().recent).toEqual(['c3', 'c9', 'c8', 'c7', 'c6', 'c5', 'c4', 'c2'])
  })
})
