// Copy and paste of a component and of whole objects, also into another scene. One text format,
// in the system clipboard and, when that cannot be used, in memory.
//
// Engine-written components are left out: they are state the engine builds again, and their ids
// belong to the world they came from. (`duplicateEntity` copies them, which is right within the one
// world it works in.) A prefab link is kept only when the whole instance is pasted back into its own
// scene: a partial copy would claim to be a part of the original.

import type { EntityId } from '../../editor/undo'
import { parseWire, stringifyWire } from '../../protocol/wireJson'
import { childCollider, fittedFor, isSolidCollider, partsFor, physicsFor } from './actions.ts'
import { describeComponent } from './catalogue.ts'
import { conflictFor, missingFor, NEEDS_PHYSICS } from './needs.ts'
import {
  entityKey,
  findObject,
  goneReason,
  objectsText,
  quoted,
  type Link,
  type ObjectFacts,
  type PlanContext,
  type Planned,
  type PlanOp,
} from './plan.ts'
import { startValue } from './startValue.ts'

const VERSION = 1

export interface ComponentClip {
  readonly kind: 'ludion-component'
  readonly version: number
  readonly scene: string
  /** {@link PlanContext}'s `scene.load` at the copy. */
  readonly load: string
  /** The names of the objects the value points at, by `index:generation`. */
  readonly names: Readonly<Record<string, string>>
  readonly component: string
  readonly value: unknown
}

export interface ObjectsClip {
  readonly kind: 'ludion-objects'
  readonly version: number
  readonly scene: string
  readonly load: string
  readonly names: Readonly<Record<string, string>>
  /** Parents before children. */
  readonly objects: readonly { readonly id: EntityId; readonly components: Record<string, unknown> }[]
}

export type Clip = ComponentClip | ObjectsClip

export function copyComponent(ctx: PlanContext, entity: EntityId, component: string): ComponentClip | null {
  const value = findObject(ctx, entity)?.components[component]
  if (value === undefined) return null
  const { id: scene, load } = ctx.scene
  return { kind: 'ludion-component', version: VERSION, scene, load, names: namesIn(ctx, value), component, value }
}

/** The names of the objects `value` points at. */
function namesIn(ctx: PlanContext, value: unknown, out: Record<string, string> = {}): Record<string, string> {
  if (isId(value)) {
    const name = findObject(ctx, value)?.name
    if (name != null) out[entityKey(value)] = name
  } else if (typeof value === 'object' && value !== null) {
    for (const item of Object.values(value)) namesIn(ctx, item, out)
  }
  return out
}

function parentOf(o: ObjectFacts): EntityId | undefined {
  return o.components.Parent as EntityId | undefined
}

/** The selected objects with everything under them. */
export function copyObjects(ctx: PlanContext, selected: readonly EntityId[]): ObjectsClip | null {
  const taken = new Map<string, ObjectFacts>()
  const take = (object: ObjectFacts) => {
    if (taken.has(entityKey(object.entity))) return
    taken.set(entityKey(object.entity), object)
    for (const child of ctx.objects) {
      const parent = parentOf(child)
      if (parent !== undefined && entityKey(parent) === entityKey(object.entity)) take(child)
    }
  }
  for (const id of selected) {
    const object = findObject(ctx, id)
    if (object !== undefined) take(object)
  }
  if (taken.size === 0) return null

  const depth = (o: ObjectFacts): number => {
    const parent = parentOf(o)
    const above = parent === undefined ? undefined : taken.get(entityKey(parent))
    return above === undefined ? 0 : 1 + depth(above)
  }
  const objects = [...taken.values()]
    .sort((a, b) => depth(a) - depth(b))
    .map((o) => ({
      id: o.entity,
      components: Object.fromEntries(
        Object.entries(o.components).filter(
          ([name]) => name === 'PrefabInstance' || !describeComponent(name, ctx.schemas[name]).engineWritten,
        ),
      ),
    }))
  const { id: scene, load } = ctx.scene
  const names = namesIn(ctx, objects.map((o) => o.components))
  return { kind: 'ludion-objects', version: VERSION, scene, load, names, objects }
}

export function writeClip(clip: Clip): string {
  return stringifyWire(clip, 2)
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
}

function isId(value: unknown): value is EntityId {
  return (
    isRecord(value) &&
    Object.keys(value).length === 2 &&
    typeof value.index === 'number' &&
    typeof value.generation === 'number'
  )
}

/** The clip in `text`, or why there is none; never throws. */
export function readClip(text: string): Clip | { refused: string } {
  const foreign = { refused: 'There is nothing to paste; copy a component or an object first.' }
  const broken = { refused: 'The copied text is damaged; copy it again.' }
  let data: unknown
  try {
    data = parseWire(text)
  } catch {
    return text.includes('"ludion-') ? broken : foreign
  }
  if (!isRecord(data) || (data.kind !== 'ludion-component' && data.kind !== 'ludion-objects')) return foreign
  if (data.version !== VERSION) {
    return { refused: 'This was copied from another version of the editor; copy it again here.' }
  }
  if (typeof data.scene !== 'string') return broken
  if (data.kind === 'ludion-component') {
    return typeof data.component === 'string' && data.value !== undefined ? (data as unknown as Clip) : broken
  }
  const objects = data.objects
  const whole =
    Array.isArray(objects) &&
    objects.length > 0 &&
    objects.every((o) => isRecord(o) && isId(o.id) && isRecord(o.components))
  return whole ? (data as unknown as Clip) : broken
}

let memory: string | null = null
/** Whether the system clipboard still holds something older than `memory`. */
let stale = false

export interface SystemClipboard {
  readText(): Promise<string>
  writeText(text: string): Promise<void>
}

function system(): SystemClipboard | null {
  return typeof navigator === 'undefined' ? null : (navigator.clipboard ?? null)
}

export async function putClip(clip: Clip, board: SystemClipboard | null = system()): Promise<void> {
  memory = writeClip(clip)
  stale = false
  try {
    await board?.writeText(memory)
  } catch {
    stale = true
  }
}

/** The system clipboard's text, else what was last copied here. */
export async function takeClip(board: SystemClipboard | null = system()): Promise<Clip | { refused: string }> {
  try {
    const text = stale ? null : await board?.readText()
    if (text != null && text !== '') return readClip(text)
  } catch {
    // Reading is often not allowed.
  }
  return readClip(memory ?? '')
}

type Path = string[]

/**
 * `value` with every entity id rewritten. `links` takes the places that await a copy's id; `lost`
 * the places whose object is not there.
 */
function rewrite(
  value: unknown,
  path: Path,
  how: (id: EntityId) => EntityId | { key: string } | null,
  links: Omit<Link, 'component'>[],
  lost: { path: Path; id: EntityId }[],
): unknown {
  if (isId(value)) {
    const next = how(value)
    if (next === null) lost.push({ path, id: value })
    else if ('key' in next) links.push({ path, key: next.key })
    else return next
    return value
  }
  if (Array.isArray(value)) return value.map((item, i) => rewrite(item, [...path, String(i)], how, links, lost))
  if (isRecord(value)) {
    return Object.fromEntries(
      Object.entries(value).map(([key, item]) => [key, rewrite(item, [...path, key], how, links, lost)]),
    )
  }
  return value
}

/** Whether the schema says the last key of `path` cannot be left out. */
function requiredAt(root: unknown, path: Path): boolean {
  const branches = (node: unknown, depth: number): Record<string, unknown>[] => {
    if (!isRecord(node) || depth > 12) return []
    const ref = typeof node.$ref === 'string' ? node.$ref.split('/').at(-1)! : null
    const named = ref === null ? undefined : (root as { $defs?: Record<string, unknown> }).$defs?.[ref]
    const listed = [node.anyOf, node.oneOf, node.allOf].flatMap((b) => (Array.isArray(b) ? b : []))
    return [node, ...[named, ...listed].flatMap((b) => branches(b, depth + 1))]
  }
  let nodes = branches(root, 0)
  for (const key of path.slice(0, -1)) {
    nodes = nodes.flatMap((n) =>
      branches((n.properties as Record<string, unknown> | undefined)?.[key] ?? (/^\d+$/.test(key) ? n.items : undefined), 0),
    )
  }
  const last = path.at(-1)!
  return nodes.some((n) => Array.isArray(n.required) && n.required.includes(last))
}

/**
 * `value` without the places in `lost`: the smallest part around each that can be left out, or
 * `undefined` when only the whole component can.
 */
function without(schema: unknown, value: unknown, lost: readonly Path[]): unknown {
  const out = structuredClone(value)
  // Last first, so that the indices still to come stay right.
  for (const path of [...lost].reverse()) {
    let depth = path.length
    for (; depth > 0; depth--) {
      const parent = path.slice(0, depth - 1).reduce<unknown>((v, k) => (v as Record<string, unknown> | undefined)?.[k], out)
      if (parent === undefined) break
      const key = path[depth - 1]!
      if (Array.isArray(parent)) {
        parent.splice(Number(key), 1)
        break
      }
      const alone = depth > 1 && Object.keys(parent as object).length === 1
      if (!alone && !requiredAt(schema, path.slice(0, depth))) {
        delete (parent as Record<string, unknown>)[key]
        break
      }
    }
    if (depth === 0) return undefined
  }
  return out
}

/** The object `id` names, only in the load it was copied from. */
function still(ctx: PlanContext, clip: Clip, id: EntityId): EntityId | null {
  if (clip.load !== ctx.scene.load) return null
  const found = findObject(ctx, id)
  const name = clip.names?.[entityKey(id)]
  return found !== undefined && (name === undefined || found.name === name) ? id : null
}

function lostNote(clip: Clip, title: string, ids: readonly EntityId[], dropped: boolean): string {
  const names = ids.map((id) => clip.names?.[entityKey(id)] ?? 'an object')
  const so = dropped ? `${title} was left out` : 'that part was removed'
  return `${title} pointed at ${[...new Set(names)].join(' and ')}, which is not here, so ${so}.`
}

function instanceIsWhole(ctx: PlanContext, clip: ObjectsClip, root: unknown): boolean {
  if (!isId(root)) return false
  const inSet = new Set(clip.objects.map((o) => entityKey(o.id)))
  return ctx.objects.every((o) => {
    const link = o.components.PrefabInstance as { root?: EntityId } | undefined
    return link?.root === undefined || entityKey(link.root) !== entityKey(root) || inSet.has(entityKey(o.entity))
  })
}

export function planPasteObjects(ctx: PlanContext, clip: ObjectsClip): Planned {
  const home = clip.scene === ctx.scene.id
  const keys = new Map(clip.objects.map((o, i) => [entityKey(o.id), `paste-${i}`]))
  const titleOf = (name: string) => quoted(describeComponent(name, ctx.schemas[name]).title)
  // What a fitted collider is measured against: the copies, not what stands in the scene.
  const copies: PlanContext = {
    ...ctx,
    objects: clip.objects.map((o) => ({ entity: o.id, name: null, components: o.components })),
    sizeOf: () => ({}),
  }
  const notes = new Set<string>()
  let physics = false
  const ops: PlanOp[] = []

  for (const [i, object] of clip.objects.entries()) {
    const components: Record<string, unknown> = {}
    let links: Link[] = []
    for (const [name, value] of Object.entries(object.components)) {
      if (ctx.schemas[name] === undefined) {
        notes.add(`This project has no ${titleOf(name)}, so it was left out.`)
        continue
      }
      if (name === 'PrefabInstance') {
        const root = (value as { root?: unknown }).root
        if (!home || !isId(root) || !keys.has(entityKey(root)) || !instanceIsWhole(ctx, clip, root)) {
          notes.add('The copy is no longer linked to its prefab.')
          continue
        }
      }
      const pending: Omit<Link, 'component'>[] = []
      const lost: { path: Path; id: EntityId }[] = []
      const next = rewrite(
        value,
        [],
        (id) => {
          const key = keys.get(entityKey(id))
          return key === undefined ? still(ctx, clip, id) : { key }
        },
        pending,
        lost,
      )
      const kept = lost.length === 0 ? next : without(ctx.schemas[name], next, lost.map((l) => l.path))
      if (lost.length > 0) {
        const ids = lost.map((l) => l.id)
        notes.add(
          name === 'Parent'
            ? `The parent ${clip.names?.[entityKey(ids[0]!)] ?? 'object'} stayed behind, so the position is now measured from the middle of the scene.`
            : lostNote(clip, titleOf(name), ids, kept === undefined),
        )
      }
      if (kept === undefined) continue
      components[name] = kept
      links.push(...pending.map((l) => ({ ...l, component: name })))
    }

    const drop = (name: string, why: string) => {
      delete components[name]
      links = links.filter((l) => l.component !== name)
      notes.add(why)
    }
    const held: string[] = []
    // A Collider goes last, so that it is the one left out beside what brings its own.
    const names = Object.keys(components).sort((a, b) => Number(a === 'Collider') - Number(b === 'Collider'))
    for (const name of names) {
      const other = conflictFor(name, held)
      if (other !== null) drop(name, `${titleOf(name)} cannot share an object with ${titleOf(other)}, so it was left out.`)
      else held.push(name)
    }
    for (const name of held) {
      // An object without a Transform stands at the origin, and stays as it was.
      for (const part of missingFor(name, Object.keys(components)).filter((p) => p !== 'Transform')) {
        const taken = partsFor(copies, { entity: object.id, name: null, components }, part, undefined)
        if ('refused' in taken || startValue(part).needsChoice.length > 0) {
          drop(name, `${titleOf(name)} needs ${titleOf(part)}, which cannot be added here, so it was left out.`)
          break
        }
        // The fit depends on what asks for the collider.
        const value = part === 'Collider' ? fittedFor(copies, object.id, components, name) : taken.parts.at(-1)!.value
        components[part] = value
        notes.add(`Also added ${titleOf(part)}, which ${titleOf(name)} needs.`)
        taken.notes.forEach((n) => notes.add(n))
      }
    }
    if (components.Collider !== undefined && components.Parent !== undefined) {
      const child = childCollider(components.Collider)
      if (child === null) drop('Collider', 'A child cannot have a rigid body, so the "Collider" was left out.')
      else components.Collider = child
    }
    physics ||= Object.keys(components).some((n) => NEEDS_PHYSICS.has(n))
    physics ||= components.Collider !== undefined && isSolidCollider(components.Collider)
    ops.push({ op: 'spawn', key: `paste-${i}`, from: object.id, components, links })
  }

  const scene = physics ? physicsFor(ctx) : {}
  if ('refused' in scene) return scene
  if (scene.note !== undefined) notes.add(scene.note)
  const first = clip.objects[0]!.components.Name
  const what = clip.objects.length === 1 && typeof first === 'string' ? first : `${clip.objects.length} objects`
  return {
    label: `Paste ${what}`,
    ops,
    ...(scene.settings === undefined ? {} : { settings: scene.settings }),
    notes: [...notes],
  }
}

/** Sets the copied component on each target, replacing what is there. */
export function planPasteComponent(ctx: PlanContext, clip: ComponentClip, targets: readonly EntityId[]): Planned {
  const gone = goneReason(ctx, targets)
  if (gone !== undefined) return { refused: gone }
  const objects = targets.map((t) => findObject(ctx, t)).filter((o): o is ObjectFacts => o !== undefined)
  if (objects.length === 0) return { refused: 'Select the object to paste onto first.' }
  const title = describeComponent(clip.component, ctx.schemas[clip.component]).title
  const named = quoted(title)
  if (ctx.schemas[clip.component] === undefined) {
    return { refused: `This project has no ${named}, so it cannot be pasted here.` }
  }
  const notes = new Set<string>()
  const lost: { path: Path; id: EntityId }[] = []
  const next = rewrite(clip.value, [], (id) => still(ctx, clip, id), [], lost)
  const value = lost.length === 0 ? next : without(ctx.schemas[clip.component], next, lost.map((l) => l.path))
  if (value === undefined) {
    const name = clip.names?.[entityKey(lost[0]!.id)] ?? 'an object'
    return { refused: `${named} points at ${name}, which is not here; add ${named} and choose the object.` }
  }
  if (lost.length > 0) notes.add(lostNote(clip, named, lost.map((l) => l.id), false))

  const ops: PlanOp[] = []
  let physics = false
  for (const object of objects) {
    const taken = partsFor(ctx, object, clip.component, value)
    if ('refused' in taken) return taken
    physics ||= taken.physics
    taken.notes.forEach((n) => notes.add(n))
    taken.added.forEach((a) => notes.add(`Also added ${quoted(a)}, which ${named} needs.`))
    for (const part of taken.parts) ops.push({ op: 'set', entity: object.entity, ...part })
  }
  const scene = physics ? physicsFor(ctx) : {}
  if ('refused' in scene) return scene
  if (scene.note !== undefined) notes.add(scene.note)
  return {
    label: `Paste ${title} onto ${objectsText(ctx, targets)}`,
    ops,
    ...(scene.settings === undefined ? {} : { settings: scene.settings }),
    notes: [...notes],
  }
}
