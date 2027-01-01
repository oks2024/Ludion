import { afterEach, beforeAll, describe, expect, it } from 'vitest'
import type { ProtocolClient } from '../../protocol/client'
import { sceneStore } from '../store/scene.ts'
import { selectionStore } from '../store/selection.ts'
import { sessionStore } from '../store/session.ts'
import type { MenuEntry } from '../ui/menuModel.ts'
import { hiddenStore } from './hidden.ts'
import { addMenu, objectMenu } from './menus.ts'
import { objectsStore } from './objectsStore.ts'
import { id, link, row } from './testRows.ts'
import { REFUSED } from './tree.ts'

const labels = (menu: readonly MenuEntry[]) =>
  menu.map((e) => (e.kind === 'separator' ? '-' : e.label))
const entry = (menu: readonly MenuEntry[], label: string) => {
  const found = menu.find((e) => e.kind !== 'separator' && e.label === label)
  if (found === undefined) throw new Error(`no "${label}" in the menu`)
  return found as Extract<MenuEntry, { label: string }> & { disabledReason?: string }
}
const select = (...ids: number[]) => selectionStore.getState().select(ids.map(id))

beforeAll(() => {
  sessionStore.getState().set({ client: {} as ProtocolClient, connection: 'connected' })
})

afterEach(() => {
  sessionStore.getState().setMode('edit')
  sceneStore.getState().set({ base: null })
  hiddenStore.setState({ send: null })
  selectionStore.getState().clear()
})

const rows = [
  row(0, 'Forge'),
  row(1, 'anvil', 0),
  row(2, 'stall/stall', null, link(2, 'stall')),
  row(3, 'stall/awning', 2, link(2, 'stall/awning')),
]

describe('the menu of an object', () => {
  beforeAll(() => {
    objectsStore.setState({ rows, loaded: true })
    sessionStore.getState().setMode('edit')
  })

  it('is in the order of the design', () => {
    select(1)
    expect(labels(objectMenu())).toEqual([
      'Frame in view',
      'Rename',
      'Duplicate',
      'Copy',
      'Paste',
      '-',
      'Put in a group',
      'Move to top level',
      '-',
      'Delete',
    ])
  })

  it('adds the prefab entries on a part, and hiding once it can be done', () => {
    select(3)
    hiddenStore.setState({ send: async (ids) => ids })
    const menu = objectMenu()
    expect(labels(menu)).toEqual(
      expect.arrayContaining([
        'Hide',
        'Show all',
        'Apply to prefab',
        'Revert to prefab',
        'Revert changes',
        'Unpack prefab',
      ]),
    )
    expect(entry(menu, 'Rename').disabledReason).toBe(REFUSED.partName)
    expect(entry(menu, 'Move to top level').disabledReason).toBe(REFUSED.part)
    expect(entry(menu, 'Delete').disabledReason).toBeUndefined()
  })

  it('says why in Play and on an inherited object', () => {
    select(1)
    sessionStore.getState().setMode('play')
    expect(entry(objectMenu(), 'Delete').disabledReason).toBe('Stop Play to change the scene.')
    sessionStore.getState().setMode('edit')
    sceneStore.getState().set({
      base: {
        scene: 'night.yaml',
        base: 'day.yaml',
        layers: ['day.yaml'],
        inherited: new Map([['1:0', 0]]),
      },
    })
    const menu = objectMenu()
    expect(entry(menu, 'Delete').disabledReason).toBe(REFUSED.inherited)
    expect(labels(menu)).toContain('Open base scene')
  })
})

describe('the Add menu', () => {
  const prefab = { file: 'p/stall.yaml', path: 'p/stall.yaml', kind: 'prefab', name: 'stall' }

  it('has a heading over each group, then the prefabs of the project', () => {
    sessionStore.getState().setMode('edit')
    const menu = addMenu([prefab, { file: 'a.png', path: 'a.png', kind: 'image', name: 'a' }])
    expect(menu.filter((e) => e.kind === 'heading').map((e) => e.label)).toEqual([
      'Basic',
      'Light and view',
      'Game',
      'Interface',
    ])
    expect(labels(menu).slice(-3)).toEqual(['-', 'More', 'From assets'])
    const more = entry(menu, 'More')
    expect(more.kind === 'submenu' && labels(more.items)).toEqual([
      'Reflection probe',
      'Drop shadow',
      'Decal',
    ])
    const assets = entry(menu, 'From assets')
    expect(assets.kind === 'submenu' && labels(assets.items)).toEqual(['stall'])
    expect(entry(addMenu([]), 'From assets').disabledReason).toBe('This project has no prefab yet.')
  })

  it('says why in Play', () => {
    sessionStore.getState().setMode('play')
    expect(entry(addMenu([prefab]), 'Cube').disabledReason).toBe('Stop Play to change the scene.')
    expect(entry(addMenu([prefab]), 'From assets').disabledReason).toBe(
      'Stop Play to change the scene.',
    )
  })
})
