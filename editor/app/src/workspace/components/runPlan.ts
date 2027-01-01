// Runs a plan one command at a time and records it as one undo step. A failure half way puts back
// what was done.

import type { Command, ResponseBody } from '@ludion/protocol'
import { mutationToEntries } from '../../editor/mutations'
import { type CallFn, type EntityId, inverseCommand, respawnCommand, type UndoEntry } from '../../editor/undo'
import { componentSet, entityRef } from '../../protocol/commands'
import { diagnosticText, toDiagnostic } from '../../viewer/diagnostic'
import { entityKey, type Link, type Plan, type PlanOp, type Target } from './plan.ts'
import type { SceneSettings } from './wire.ts'

/** The scene's blocks before and after a step, to be undone and redone with its entries. */
export interface SettingsChange {
  readonly previous: SceneSettings
  readonly next: SceneSettings
}

export interface RunDeps {
  readonly call: CallFn
  /** Makes one undo step of `entries` and, when given, `settings`. */
  readonly record: (entries: UndoEntry[], label: string, settings?: SettingsChange) => void
  /** `scene.settings`: resolves to the blocks as they were. Absent while the engine lacks it. */
  readonly settings?: (set: SceneSettings) => Promise<SceneSettings>
}

export type RunResult =
  | {
      readonly ok: true
      /** The objects `spawn` ops made, in plan order. */
      readonly spawned: EntityId[]
      readonly notes: string[]
    }
  | {
      readonly ok: false
      /** In plain words. */
      readonly message: string
      /** The engine's own text, to show only when asked for. */
      readonly detail: string
      readonly restored: boolean
    }

type Spawn = Extract<PlanOp, { op: 'spawn' }>

function withId(value: unknown, path: readonly string[], id: EntityId): unknown {
  const [key, ...rest] = path
  if (key === undefined) return entityRef(id)
  const copy = (Array.isArray(value) ? [...value] : { ...(value as object) }) as Record<string, unknown>
  copy[key] = withId(copy[key], rest, id)
  return copy
}

export async function runPlan(plan: Plan, deps: RunDeps): Promise<RunResult> {
  const entries: UndoEntry[] = []
  const ids = new Map<string, EntityId>()
  const notes = [...plan.notes]
  let change: SettingsChange | undefined

  const send = async (command: Command): Promise<ResponseBody> => {
    const body = await deps.call(command)
    entries.push(...mutationToEntries({ command, body }))
    return body
  }
  const resolve = (target: Target): EntityId => {
    if (!('key' in target)) return target
    const id = ids.get(target.key)
    if (id === undefined) throw new Error(`no object was made for ${target.key}`)
    return id
  }
  const set = (entity: EntityId, component: string, value: unknown) =>
    send(componentSet(entity, component, value as object))

  const spawnAll = async (spawns: Spawn[]) => {
    const waiting = [...spawns]
    const later: { spawn: Spawn; component: string }[] = []
    while (waiting.length > 0) {
      const ready = waiting.findIndex((s) => s.links.every((l) => ids.has(l.key)))
      // Objects that name each other: one goes without those components, which are set after.
      const spawn = waiting.splice(Math.max(ready, 0), 1)[0]!
      const components = { ...spawn.components }
      for (const link of spawn.links) {
        if (ids.has(link.key)) components[link.component] = withId(components[link.component], link.path, ids.get(link.key)!)
      }
      const held = new Set(spawn.links.filter((l) => !ids.has(l.key)).map((l) => l.component))
      for (const component of held) {
        delete components[component]
        later.push({ spawn, component })
      }
      const body = (await send(respawnCommand(spawn.from, components))) as { entity?: EntityId }
      if (body.entity === undefined) throw new Error('The engine did not say which object it made.')
      ids.set(spawn.key, body.entity)
    }
    for (const { spawn, component } of later) {
      const links = spawn.links.filter((l: Link) => l.component === component)
      const value = links.reduce((v, l) => withId(v, l.path, ids.get(l.key)!), spawn.components[component])
      await set(ids.get(spawn.key)!, component, value)
    }
  }

  try {
    if (plan.settings !== undefined) {
      if (deps.settings === undefined) {
        notes.push('Physics is off for this scene; turn it on in the World tab, or this will not work.')
      } else {
        change = { previous: await deps.settings(plan.settings), next: plan.settings }
        notes.push('Also turned on physics for this scene.')
      }
    }
    await spawnAll(plan.ops.filter((op): op is Spawn => op.op === 'spawn'))
    for (const op of plan.ops) {
      if (op.op === 'set') await set(resolve(op.entity), op.component, op.value)
      else if (op.op === 'remove') {
        await send({ method: 'component.remove', params: { entity: entityRef(op.entity), component: op.component } })
      }
    }
  } catch (error) {
    const stayed: UndoEntry[] = []
    const destroyed = new Set<string>()
    for (const entry of [...entries].reverse()) {
      try {
        await deps.call(inverseCommand(entry))
        if (entry.kind === 'spawn') destroyed.add(entityKey(entry.entity))
      } catch {
        stayed.unshift(entry)
      }
    }
    let kept: SettingsChange | undefined
    if (change !== undefined) {
      try {
        await deps.settings!(change.previous)
      } catch {
        kept = change
      }
    }
    const left = stillThere(entries, stayed, destroyed)
    const restored = left.length === 0 && kept === undefined
    // Only what stayed is recorded, so that Undo can finish the job.
    if (!restored) deps.record(left, plan.label, kept)
    const after = restored
      ? 'Nothing was changed.'
      : 'Some of it could not be put back: press Undo, then check the scene before you save.'
    return { ok: false, message: `${plan.label} did not work. ${after}`, detail: diagnosticText(toDiagnostic(error)), restored }
  }

  if (entries.length > 0 || change !== undefined) deps.record(entries, plan.label, change)
  return {
    ok: true,
    spawned: plan.ops.flatMap((op) => (op.op === 'spawn' ? [ids.get(op.key)!] : [])),
    notes,
  }
}

/** `stayed` without what went with a destroyed object or one of its parents. */
function stillThere(all: readonly UndoEntry[], stayed: UndoEntry[], destroyed: ReadonlySet<string>): UndoEntry[] {
  const parents = new Map<string, EntityId>()
  for (const entry of all) {
    const parent = entry.kind === 'spawn' ? (entry.components.Parent as EntityId | undefined) : undefined
    if (parent !== undefined) parents.set(entityKey(entry.entity), parent)
  }
  const gone = (entity: EntityId): boolean => {
    const parent = parents.get(entityKey(entity))
    return destroyed.has(entityKey(entity)) || (parent !== undefined && gone(parent))
  }
  return stayed.filter((entry) => !gone(entry.entity))
}
