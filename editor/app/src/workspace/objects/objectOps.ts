// The only place that changes objects. Each operation sends its commands and answers with what undo
// needs; `runObjectOp` records, selects and reports for all of them.

import type { Command } from '@ludion/protocol'
import { isMutation } from '../../editor/editGate'
import { destroyEntity, duplicateEntity, spawnArchetype, type EntityOpResult } from '../../editor/entity-ops'
import { displayName, entityKey, parseHierarchy, type HierarchyRow } from '../../editor/hierarchy'
import { mutationToEntries, reparentEntries } from '../../editor/mutations'
import { componentsFor, sceneCameras, spawnCommand } from '../../editor/palette'
import { runInstanceAction, type InstanceOp } from '../../editor/prefab-actions'
import { freeInstanceName, placePrefab } from '../../editor/prefab-place'
import { inheritedFrom } from '../../editor/scene-base'
import { joinDeletes, type CallFn, type UndoEntry } from '../../editor/undo'
import { ProtocolClientError, ProtocolError, type ProtocolClient } from '../../protocol/client'
import { componentSet, entityRef } from '../../protocol/commands'
import { diagnosticText, toDiagnostic } from '../../viewer/diagnostic'
import { sceneInFront } from '../commands/target.ts'
import { services } from '../services.ts'
import type { AppState } from '../store/appState.ts'
import { answered } from '../store/answered.ts'
import { editLock } from '../store/editLock.ts'
import { sceneStore } from '../store/scene.ts'
import { selectionStore } from '../store/selection.ts'
import { selectInPlay, sessionStore } from '../store/session.ts'
import type { EntityId } from '../store/types.ts'
import { showToast } from '../ui/toasts.ts'
import type { Vec3 } from '../frame/sceneControls.ts'
import { refreshObjects } from './objectsStore.ts'
import { RECIPES } from './recipes.ts'
import { REFUSED, moveRefusal, topMost, type Locked } from './tree.ts'

export interface OpResult {
  entries: UndoEntry[]
  select?: readonly EntityId[]
  error?: unknown
  /** What a copy could not take over, one sentence each. */
  notes?: readonly string[]
}

export interface ObjectOps {
  /** `sound` is the file a new Sound plays. */
  add(archetypeId: string, at: Vec3 | null, sound?: string): Promise<OpResult>
  addPrefab(path: string, at: Vec3): Promise<OpResult>
  remove(ids: readonly EntityId[]): Promise<OpResult>
  duplicate(ids: readonly EntityId[]): Promise<OpResult>
  rename(id: EntityId, name: string): Promise<OpResult>
  setParent(ids: readonly EntityId[], parent: EntityId | null): Promise<OpResult>
  group(ids: readonly EntityId[], name: string): Promise<OpResult>
  prefab(op: InstanceOp, id: EntityId, pointer?: string): Promise<OpResult>
}

export const isInherited: Locked = (id) => inheritedFrom(sceneStore.getState().base, id) !== null

const BUSY = 'Wait for the last change to finish.'

/** Why the mode forbids a change, or null. */
function modeRefusal(): string | null {
  const session = sessionStore.getState()
  if (session.mode === 'edit') return null
  return selectInPlay(session) ? 'Stop Play to change the scene.' : 'Connect to the game first.'
}

/** Why the scene cannot be changed now, or null. */
export function editRefusal(s: AppState): string | null {
  if (s.session.client === null || !sceneInFront(s)) return 'Open the scene to use this.'
  return modeRefusal() ?? (editLock.busy() ? BUSY : null)
}

const nothing = (error?: unknown): OpResult => ({ entries: [], error })
const refused = (reason: string): OpResult => nothing(new Error(reason))

const failed = (what: string, error: unknown): Error =>
  new Error(`${what} ${diagnosticText(toDiagnostic(error))}`)

const landed = (result: EntityOpResult): UndoEntry[] => result.records.flatMap(mutationToEntries)

const nameIn = (rows: readonly HierarchyRow[], id: EntityId): string => {
  const row = rows.find((r) => entityKey(r.entity) === entityKey(id))
  return row === undefined ? `Object ${id.index}` : displayName(row)
}

const names = (rows: readonly HierarchyRow[]): string[] =>
  rows.flatMap((r) => (r.name === null ? [] : [r.name]))

/** What is left to say when the connection goes while several objects are worked through. */
function lostHalfWay(doing: string, done: number, of: number, state: string): Error {
  const count =
    of === 1
      ? 'Check the object after you connect again.'
      : `${done} of ${of} objects ${done === 1 ? 'is' : 'are'} ${state}.`
  return new Error(`The connection was lost while ${doing}. ${count}`)
}

/** `lost` says that the connection these calls go over has been given up. */
export function createObjectOps(call: CallFn, lost: () => boolean = () => false): ObjectOps {
  const read = async (): Promise<HierarchyRow[]> =>
    parseHierarchy(
      await call({
        method: 'query.entities',
        params: { filter: [], include: ['Name', 'Parent', 'PrefabInstance'] },
      }),
    )

  const spawn = async (command: Command): Promise<OpResult & { id?: EntityId }> => {
    const result = await spawnArchetype(command, call)
    return {
      entries: landed(result),
      select: result.newEntity === undefined ? undefined : [result.newEntity],
      id: result.newEntity,
      error: result.error,
    }
  }

  /** The cameras in the scene: a second one must not take over the picture. */
  const cameras = async () => {
    const body = await call({
      method: 'query.entities',
      params: { filter: ['Camera'], include: ['Camera', 'RenderView'] },
    })
    const { entities } = body as { entities?: { components?: Record<string, unknown> }[] }
    return sceneCameras((entities ?? []).map((e) => e.components ?? {}))
  }

  const move = async (
    rows: readonly HierarchyRow[],
    ids: readonly EntityId[],
    parent: EntityId | null,
    entries: UndoEntry[],
  ): Promise<unknown> => {
    for (const id of ids) {
      try {
        const command: Command = {
          method: 'entity.reparent',
          params: { entity: entityRef(id), parent: parent && entityRef(parent), keep: 'world' },
        }
        const body = await call(command)
        const previous = (body as { previous_transform?: unknown }).previous_transform
        let after: unknown = null
        try {
          if (previous !== undefined && previous !== null) {
            const answer = await call({
              method: 'component.get',
              params: { entity: entityRef(id), component: 'Transform' },
            })
            after = (answer as { value?: unknown }).value ?? null
          }
        } finally {
          entries.push(...reparentEntries({ command, body }, after))
        }
      } catch (error) {
        return failed(`${nameIn(rows, id)} could not be moved.`, error)
      }
    }
  }

  const each = async (
    ids: readonly EntityId[],
    { verb, doing, state }: { verb: string; doing: string; state: string },
    run: (id: EntityId) => Promise<EntityOpResult & { readonly notes?: readonly string[] }>,
  ): Promise<{ steps: UndoEntry[][]; made: EntityId[]; notes: string[]; error?: unknown }> => {
    const rows = await read()
    const chosen = topMost(rows, ids)
    const steps: UndoEntry[][] = []
    const made: EntityId[] = []
    const notes = new Set<string>()
    const so = (error?: unknown) => ({ steps, made, notes: [...notes], error })
    if (chosen.some(isInherited)) return so(new Error(REFUSED.inherited))
    for (const [done, id] of chosen.entries()) {
      const result = await run(id)
      steps.push(landed(result))
      result.notes?.forEach((note) => notes.add(note))
      if (result.newEntity !== undefined) made.push(result.newEntity)
      if (result.error !== undefined) {
        const error =
          lost() || result.error instanceof ProtocolClientError
            ? lostHalfWay(doing, done, chosen.length, state)
            : failed(`${nameIn(rows, id)} could not be ${verb}.`, result.error)
        return so(error)
      }
    }
    return so()
  }

  const setParent: ObjectOps['setParent'] = async (ids, parent) => {
    const rows = await read()
    const moved = topMost(rows, ids).filter((id) => {
      const now = rows.find((r) => entityKey(r.entity) === entityKey(id))?.parent ?? null
      return (now && entityKey(now)) !== (parent && entityKey(parent))
    })
    const reason = moveRefusal(rows, moved, parent, isInherited)
    if (reason !== null) return refused(reason)
    const entries: UndoEntry[] = []
    const error = await move(rows, moved, parent, entries)
    return { entries, select: ids, error }
  }

  return {
    async add(archetypeId, at, sound) {
      const recipe = RECIPES.find((r) => r.id === archetypeId)
      if (recipe === undefined) return refused(`There is nothing called "${archetypeId}" to add.`)
      try {
        const piece = recipe.id === 'camera' ? componentsFor(recipe, await cameras()) : null
        const components = { ...(piece ?? recipe.components) }
        if (at !== null) {
          components.Transform = { ...(components.Transform as object), translation: [...at] }
        }
        if (sound !== undefined) components.AudioEmitter = { sound }
        const name = freeInstanceName(recipe.name, names(await read()))
        return await spawn(spawnCommand({ ...recipe, name, components }))
      } catch (error) {
        return nothing(error)
      }
    },

    async addPrefab(path, at) {
      try {
        const { entries, first } = await placePrefab(path, at, call)
        return { entries, select: first === null ? undefined : [first] }
      } catch (error) {
        return nothing(error)
      }
    },

    async remove(ids) {
      const words = { verb: 'deleted', doing: 'deleting', state: 'gone' }
      const { steps, error } = await each(ids, words, (id) => destroyEntity(id, call))
      const entries = joinDeletes(steps)
      return { entries, error, select: entries.length > 0 ? [] : undefined }
    },

    async duplicate(ids) {
      const words = { verb: 'duplicated', doing: 'duplicating', state: 'copied' }
      const { steps, made, notes, error } = await each(ids, words, (id) =>
        duplicateEntity(id, call),
      )
      return { entries: steps.flat(), error, notes, select: made.length > 0 ? made : undefined }
    },

    async rename(id, name) {
      const rows = await read()
      const row = rows.find((r) => entityKey(r.entity) === entityKey(id))
      const next = name.trim()
      if (row === undefined || next === '' || next === row.name) return nothing()
      if (isInherited(id)) return refused(REFUSED.inherited)
      if (row.prefab !== null) return refused(REFUSED.partName)
      if (rows.some((r) => r.name === next)) return refused(`Another object is called ${next}.`)
      try {
        // On the wire a name is the bare string.
        const command = componentSet(id, 'Name', next as unknown as object)
        const body = await call(command)
        return { entries: mutationToEntries({ command, body }), select: [id] }
      } catch (error) {
        return nothing(failed(`${nameIn(rows, id)} could not be renamed.`, error))
      }
    },

    setParent,

    async group(ids, name) {
      const rows = await read()
      const chosen = topMost(rows, ids)
      if (chosen.length === 0) return nothing()
      const parents = chosen.map(
        (id) => rows.find((r) => entityKey(r.entity) === entityKey(id))?.parent ?? null,
      )
      const first = parents[0]!
      const shared = parents.every((p) => (p && entityKey(p)) === (first && entityKey(first)))
      const parent = shared ? first : null
      const reason = moveRefusal(rows, chosen, parent, isInherited)
      if (reason !== null) return refused(reason)
      try {
        const translation = shared ? await meanPosition(call, chosen) : [0, 0, 0]
        const made = await spawn({
          method: 'entity.spawn',
          params: {
            name: freeInstanceName(name, names(rows)),
            components: {
              Transform: { translation, rotation: [0, 0, 0], scale: [1, 1, 1] },
              ...(parent !== null && { Parent: entityRef(parent) }),
            },
          },
        })
        if (made.id === undefined) return nothing(made.error)
        const entries = [...made.entries]
        const error = await move(rows, chosen, made.id, entries)
        return { entries, select: [made.id], error }
      } catch (error) {
        return nothing(error)
      }
    },

    async prefab(op, id, pointer) {
      try {
        const { entries } = await runInstanceAction(op, id, call, pointer)
        return { entries }
      } catch (error) {
        return nothing(error)
      }
    },
  }
}

/** The middle of the local positions of those of `ids` that have one. */
async function meanPosition(call: CallFn, ids: readonly EntityId[]): Promise<number[]> {
  const body = await call({
    method: 'query.entities',
    params: { filter: ['Transform'], include: ['Transform'], entities: ids.map(entityRef) },
  })
  const entities = (body as { entities?: { components?: { Transform?: { translation?: number[] } } }[] })
    .entities
  const places = (entities ?? []).flatMap((e) => {
    const at = e.components?.Transform?.translation
    return at === undefined ? [] : [at]
  })
  return [0, 1, 2].map((axis) =>
    places.length === 0 ? 0 : places.reduce((sum, at) => sum + at[axis]!, 0) / places.length,
  )
}

/**
 * Runs one operation on the scene in front, alone: one undo step, the selection, the error. The list
 * is read again once the next change may start.
 */
export async function runObjectOp(op: (ops: ObjectOps) => Promise<OpResult>): Promise<OpResult> {
  const { client } = sessionStore.getState()
  const why =
    client === null
      ? 'Open the scene first.'
      : (modeRefusal() ?? (editLock.busy() ? BUSY : null))
  if (client === null || why !== null) {
    const result = refused(why!)
    services().report(toDiagnostic(result.error))
    return result
  }
  let result = nothing()
  await editLock.run(async () => {
    result = await perform(client, op)
  })
  await refreshObjects()
  return result
}

async function perform(
  client: ProtocolClient,
  op: (ops: ObjectOps) => Promise<OpResult>,
): Promise<OpResult> {
  const { epoch } = sceneStore.getState()
  const lost = () => sessionStore.getState().client !== client
  /** A change was sent and its answer never came: the engine may have applied it. */
  let unanswered = false
  const call = (command: Command) =>
    answered(client, command).catch((error: unknown) => {
      // A refusal is an answer.
      if (isMutation(command.method) && !(error instanceof ProtocolError)) unanswered = true
      throw error
    })
  let result: OpResult
  try {
    result = await op(createObjectOps(call, lost))
  } catch (error) {
    result = nothing(error)
  }
  // The answers are about a world that has been replaced meanwhile: nothing to record of it.
  if (!lost() && sceneStore.getState().epoch === epoch) {
    if (result.entries.length > 0) services().record(result.entries)
    if (result.select !== undefined) selectionStore.getState().select(result.select)
    // Nothing records such a change, and a close must still ask.
    if (unanswered) services().markEdited()
  }
  if (result.error !== undefined) {
    services().report(toDiagnostic(result.error))
  } else if (result.notes !== undefined && result.notes.length > 0) {
    showToast({ message: result.notes.join(' ') })
  }
  return result
}
