// The objects of the scene, read from the engine by one poll for the whole window.

import type { ResponseBody } from '@ludion/protocol'
import { useEffect } from 'react'
import { useStore } from 'zustand'
import { createStore } from 'zustand/vanilla'
import {
  EMPTY_OVERRIDES,
  entityKey,
  parseHierarchy,
  sameRows,
  type HierarchyRow,
  type OverrideView,
} from '../../editor/hierarchy'
import { parseOverrides, shouldRefresh } from '../../editor/prefab-overrides'
import type { ProtocolClient } from '../../protocol/client'
import { stringifyWire } from '../../protocol/wireJson'
import { projectStore, useProject } from '../store/project.ts'
import { sceneStore } from '../store/scene.ts'
import { sessionStore, useSession } from '../store/session.ts'
import { watch } from '../store/watch.ts'
import { PROBED, objectType, type ObjectType } from './objectType.ts'

export interface ObjectsData {
  readonly rows: readonly HierarchyRow[]
  /** By `index:generation`. */
  readonly types: ReadonlyMap<string, ObjectType>
  readonly overrides: OverrideView
  readonly loaded: boolean
  /** The sim frame of the last answer. It moves while the game runs, so nothing drawn selects it. */
  readonly frame: number | null
  /** The project and the scene epoch of the world these rows were read from. */
  readonly projectDir: string
  readonly epoch: number
}

const EMPTY: ObjectsData = {
  rows: [],
  types: new Map(),
  overrides: EMPTY_OVERRIDES,
  loaded: false,
  frame: null,
  projectDir: '',
  epoch: -1,
}

export const objectsStore = createStore<ObjectsData>()(() => EMPTY)

// Rows of a replaced world would be acted on as if they were of the new one.
watch(sceneStore, (state, previous) => {
  if (state.epoch === previous.epoch) return
  objectsStore.setState({ ...EMPTY, projectDir: objectsStore.getState().projectDir })
})

export function useObjects<T>(selector: (state: ObjectsData) => T): T {
  return useStore(objectsStore, selector)
}

const POLL_MS = 300
const TYPES_MS = 2000

type Components = ReadonlyMap<string, ReadonlySet<string>>

function idsIn(body: ResponseBody): Set<string> {
  return new Set(parseHierarchy(body).map((row) => entityKey(row.entity)))
}

function typesOf(rows: readonly HierarchyRow[], has: Components): ReadonlyMap<string, ObjectType> {
  const parents = new Set(rows.flatMap((r) => (r.parent === null ? [] : [entityKey(r.parent)])))
  const next = new Map(
    rows.map((row) => {
      const key = entityKey(row.entity)
      const type = objectType((component) => has.get(component)?.has(key) === true, {
        prefabRoot: row.prefab !== null && entityKey(row.prefab.root) === key,
        children: parents.has(key),
      })
      return [key, type] as const
    }),
  )
  const old = objectsStore.getState().types
  const same = old.size === next.size && [...next].every(([key, type]) => old.get(key) === type)
  return same ? old : next
}

let refresh: (() => Promise<void>) | null = null

/** Reads the world again at once, as after an operation. */
export function refreshObjects(): Promise<void> {
  return refresh?.() ?? Promise.resolve()
}

export function startObjects(client: ProtocolClient): () => void {
  const project = projectStore.getState().projectDir()
  if (objectsStore.getState().projectDir !== project) {
    objectsStore.setState({ ...EMPTY, projectDir: project })
  }
  let stopped = false
  let timer: ReturnType<typeof setTimeout> | undefined
  let components: Components = new Map()
  let typedIds = ''
  let typedAt = 0
  let overridesBody: ResponseBody | null = null
  let overridesText = ''
  let overridesAt: number | null = null
  let forced = false

  const pass = async (): Promise<void> => {
    const force = forced
    forced = false
    const { epoch } = sceneStore.getState()
    const stale = () =>
      stopped || sessionStore.getState().client !== client || sceneStore.getState().epoch !== epoch

    const { body, frame } = await client.callFull({
      method: 'query.entities',
      params: { filter: [], include: ['Name', 'Parent', 'PrefabInstance'] },
    })
    if (stale()) return
    objectsStore.setState({ frame: frame ?? null })
    const read = parseHierarchy(body)
    const old = objectsStore.getState()
    // Another world reuses the ids, so what was learnt about them is asked again.
    if (!old.loaded || old.epoch !== epoch) {
      components = new Map()
      typedIds = ''
      overridesBody = null
      overridesText = ''
      overridesAt = null
    }
    const rows = old.loaded && sameRows(old.rows, read) ? old.rows : read
    const overrides = () =>
      overridesBody === null ? EMPTY_OVERRIDES : parseOverrides(overridesBody, rows)
    if (rows !== old.rows || !old.loaded || old.epoch !== epoch) {
      objectsStore.setState({
        rows,
        loaded: true,
        epoch,
        types: typesOf(rows, components),
        overrides: overrides(),
      })
      sceneStore.getState().set({ entityCount: rows.length })
    }

    const ids = rows.map((r) => entityKey(r.entity)).join()
    if (force || ids !== typedIds || Date.now() - typedAt >= TYPES_MS) {
      const sets = await Promise.all(
        PROBED.map(async (name) => {
          try {
            const answer = await client.call({
              method: 'query.entities',
              params: { filter: [name], include: [] },
            })
            return [name, idsIn(answer)] as const
          } catch {
            return [name, components.get(name) ?? new Set<string>()] as const
          }
        }),
      )
      if (stale()) return
      components = new Map(sets)
      typedIds = ids
      typedAt = Date.now()
      objectsStore.setState({ types: typesOf(rows, components) })
    }

    // The engine collapses every instance to answer this, so it is asked for seldom.
    const instances = rows.some((r) => r.prefab !== null)
    if (!instances) {
      overridesBody = null
      overridesText = ''
      if (objectsStore.getState().overrides !== EMPTY_OVERRIDES) {
        objectsStore.setState({ overrides: EMPTY_OVERRIDES })
      }
    } else if (shouldRefresh(Date.now(), overridesAt, false, force)) {
      overridesAt = Date.now()
      let next: ResponseBody | null = null
      try {
        next = await client.call({ method: 'prefab.overrides', params: {} })
      } catch {
        // The marks are advice: without an answer there are none.
      }
      if (stale()) return
      const text = next === null ? '' : stringifyWire(next)
      if (text !== overridesText) {
        overridesBody = next
        overridesText = text
        objectsStore.setState({ overrides: overrides() })
      }
    }
  }

  let chain = Promise.resolve()
  let queued: Promise<void> | null = null
  const run = (): Promise<void> => {
    if (queued === null) {
      queued = chain.then(async () => {
        queued = null
        try {
          if (!stopped) await pass()
        } catch {
          // The rows on hand stay; the next pass asks again.
        }
      })
      chain = queued
    }
    return queued
  }
  const tick = (): void => {
    void run().then(() => {
      if (!stopped) timer = setTimeout(tick, POLL_MS)
    })
  }
  const now = () => {
    forced = true
    return run()
  }
  refresh = now
  tick()
  return () => {
    stopped = true
    clearTimeout(timer)
    if (refresh === now) refresh = null
  }
}

/** Polls while the caller is mounted; the last rows stay when it leaves. */
export function useObjectsPoll(): void {
  const client = useSession((s) => s.client)
  const projectDir = useProject((s) => s.projectDir())
  useEffect(() => (client === null ? undefined : startObjects(client)), [client, projectDir])
}
