// What the list itself remembers: folds, the search, the keyboard's row and the name being typed.

import { useStore } from 'zustand'
import { createStore } from 'zustand/vanilla'
import type { HierarchyRow } from '../../editor/hierarchy'
import { readStored, writeStored } from '../store/storage.ts'
import { foldKeys, foldPaths } from './foldPaths.ts'
import { objectsStore } from './objectsStore.ts'
import { defaultCollapsed } from './tree.ts'

export interface ListState {
  /** Null until the first world is opened. */
  readonly collapsed: ReadonlySet<string> | null
  /** The world the ids in here belong to, and where its folds are stored. */
  readonly world: World | null
  readonly query: string
  /** The row the keyboard is on, and the one a Shift click takes its range from. */
  readonly active: string | null
  readonly anchor: string | null
  /** The row whose name is being typed. */
  readonly renaming: string | null
}

export interface World {
  readonly projectDir: string
  /** Empty for a scene without a file: its folds are not stored. */
  readonly scene: string
  readonly epoch: number
}

export const listStore = createStore<ListState>()(() => ({
  collapsed: null,
  world: null,
  query: '',
  active: null,
  anchor: null,
  renaming: null,
}))

export function useList<T>(selector: (state: ListState) => T): T {
  return useStore(listStore, selector)
}

const foldsKey = ({ projectDir, scene }: World): string =>
  `ludion.editor.objects.folded.${projectDir}::${scene}`

function store(world: World, collapsed: ReadonlySet<string>): void {
  // Rows of another world would name the wrong objects.
  const data = objectsStore.getState()
  if (world.scene === '' || data.epoch !== world.epoch) return
  writeStored(foldsKey(world), foldPaths(data.rows, collapsed).join('\n'))
}

/** Call with the rows of `world`, each time they change. */
export function openFolds(world: World, rows: readonly HierarchyRow[]): void {
  const { world: last, collapsed } = listStore.getState()
  const sameWorld = last?.projectDir === world.projectDir && last.epoch === world.epoch
  if (sameWorld && last.scene === world.scene) {
    // A renamed or moved object changes its path.
    if (collapsed !== null && readStored(foldsKey(world)) !== null) store(world, collapsed)
    return
  }
  if (sameWorld && last.scene !== '' && collapsed !== null) {
    // Saved under another name: what is on screen stays.
    listStore.setState({ world })
    store(world, collapsed)
    return
  }
  const raw = world.scene === '' ? null : readStored(foldsKey(world))
  listStore.setState({
    world,
    collapsed:
      raw === null ? defaultCollapsed(rows) : foldKeys(rows, new Set(raw.split('\n').filter(Boolean))),
    ...(!sameWorld && { query: '', active: null, anchor: null, renaming: null }),
  })
}

export function setFolds(collapsed: ReadonlySet<string>): void {
  listStore.setState({ collapsed })
  const { world } = listStore.getState()
  if (world !== null) store(world, collapsed)
}

export function fold(key: string, shut: boolean): void {
  const next = new Set(listStore.getState().collapsed)
  if (shut === next.has(key)) return
  if (shut) next.add(key)
  else next.delete(key)
  setFolds(next)
}
