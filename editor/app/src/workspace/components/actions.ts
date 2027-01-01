// Add and remove a component, on one object or several, as plans.

import type { EntityId } from '../../editor/undo'
import { describeComponent } from './catalogue.ts'
import { fitCollider } from './fitCollider.ts'
import { conflictFor, missingFor, NEEDS, NEEDS_PHYSICS, PRECONDITIONS, type Precondition } from './needs.ts'
import { findObject, goneReason, objectsText, quoted, type ObjectFacts, type PlanContext, type Planned, type PlanOp } from './plan.ts'
import { compose, localPose, type Pose } from './pose.ts'
import { startValue, withChoice, type Choice } from './startValue.ts'
import type { SceneSettings } from './wire.ts'

export interface AddOptions {
  /** What the user chose, by the pointer of {@link Choice}. */
  readonly choices?: Readonly<Record<string, unknown>>
}

/** What `planAdd` asks for before it can go on. */
export function choicesFor(component: string): readonly Choice[] {
  return startValue(component).needsChoice
}

function worldPose(ctx: PlanContext, object: ObjectFacts): Pose {
  let pose = localPose(object.components.Transform)
  let at: ObjectFacts | undefined = object
  for (let depth = 0; depth < 64; depth++) {
    const parent: EntityId | undefined = at.components.Parent as EntityId | undefined
    at = parent === undefined ? undefined : findObject(ctx, parent)
    if (at === undefined) break
    pose = compose(localPose(at.components.Transform), pose)
  }
  return pose
}

/** Whether the scene is a 2D one: an orthographic camera and no 3D model. */
function isFlat(ctx: PlanContext): boolean {
  const orthographic = ctx.objects.some((o) => {
    const projection = (o.components.Camera as { projection?: { type?: string } } | undefined)?.projection
    return projection?.type === 'orthographic'
  })
  return orthographic && !ctx.objects.some((o) => o.components.Mesh !== undefined)
}

function flatPlane(ctx: PlanContext, components: Record<string, unknown>): 'xy' | 'xz' | null {
  const sprite = components.Sprite as { billboard?: boolean } | undefined
  const drawnFlat = sprite !== undefined && sprite.billboard !== true && components.Mesh === undefined
  if (drawnFlat) {
    // A sprite tipped onto the ground plays on it.
    const up = localPose(components.Transform).rotation[1][1]
    return ctx.scene.plane ?? (Math.abs(up) < 1e-6 ? 'xz' : 'xy')
  }
  return isFlat(ctx) ? (ctx.scene.plane ?? 'xy') : null
}

function colliderFor(
  ctx: PlanContext,
  object: ObjectFacts,
  components: Record<string, unknown>,
  addedFor: string,
) {
  const thrust = addedFor === 'ThrustMotor'
  return fitCollider({
    components,
    pose: worldPose(ctx, { ...object, components }),
    size: ctx.sizeOf?.(object.entity) ?? {},
    flat: thrust ? null : flatPlane(ctx, components),
    ...(thrust ? { body: 'kinematic' as const } : {}),
    sensor: addedFor === 'CameraZone',
  })
}

/** The collider that `addedFor` needs on an object holding `components`. */
export function fittedFor(
  ctx: PlanContext,
  entity: EntityId,
  components: Record<string, unknown>,
  addedFor: string,
): unknown {
  return colliderFor(ctx, { entity, name: null, components }, components, addedFor).value
}

/** Whether a collider value is simulated by `physics:`: a 3D shape, or a rigid body. */
export function isSolidCollider(value: unknown): boolean {
  const { shape, body } = (value ?? {}) as { shape?: object; body?: unknown }
  const flat = shape !== undefined && ('circle' in shape || 'aabb' in shape)
  return !flat || (typeof body === 'object' && body !== null && 'rigid' in body)
}

/**
 * `value` as it may sit on a child object: a solid static body gets none there (`L1222`), so it
 * becomes kinematic; `null` for a rigid one, which cannot be a child at all (`L1221`).
 */
export function childCollider(value: unknown): unknown {
  if (!isSolidCollider(value)) return value
  const collider = value as { body?: unknown }
  const body = collider.body ?? 'static'
  if (body === 'static') return { ...collider, body: 'kinematic' }
  if (typeof body !== 'object' || body === null) return value
  if ('rigid' in body) return null
  return 'static' in body ? { ...collider, body: { kinematic: body.static } } : value
}

/** What to do about the scene's physics when something solid is added. */
export function physicsFor(ctx: PlanContext): { settings?: SceneSettings; note?: string } | { refused: string } {
  const { physics, generatedFrom, base } = ctx.scene
  if (physics === true) return {}
  // `scene.settings` replaces the whole block, so nothing is sent over one that may be there.
  if (physics === 'unknown') {
    return { note: 'Check that physics is on for this scene in the World tab, or this will not work.' }
  }
  if (generatedFrom !== null) {
    return {
      refused: `This generated scene has no physics, so add physics to ${generatedFrom} and generate the scene again.`,
    }
  }
  if (base !== null) {
    return { refused: `This scene inherits from ${base} and has no physics, so open ${base} and add physics there.` }
  }
  return { settings: { physics: { space: ctx.scene.plane === null ? 'free' : 'planar' } } }
}

export interface Parts {
  /** What to set, what is needed first; `component` last. */
  readonly parts: { component: string; value: unknown }[]
  readonly physics: boolean
  readonly notes: string[]
  /** Titles of what comes along. */
  readonly added: string[]
}

/**
 * What putting `component` on `object` takes: the checks and companions that Add and Paste share.
 * Without `own`, the component gets its start value, a Collider a fitted one.
 */
export function partsFor(
  ctx: PlanContext,
  object: ObjectFacts,
  component: string,
  own: unknown,
): Parts | { refused: string } {
  const titleOf = (name: string) => quoted(describeComponent(name, ctx.schemas[name]).title)
  const title = titleOf(component)
  const name = object.name ?? 'The object'
  const present = Object.keys(object.components)
  const condition = PRECONDITIONS.get(component)
  if (condition !== undefined && object.components[component] === undefined) {
    const holder = holderOf(ctx, object, condition.on)
    if (!condition.any.some((c) => holder?.[c] !== undefined)) {
      return { refused: `${name} cannot have ${title} yet: ${condition.hint}.` }
    }
  }
  const needed = missingFor(component, present)
  for (const part of [...needed, component]) {
    const other = conflictFor(part, [...present, ...needed, component])
    if (other !== null) {
      return { refused: `${name} cannot have both ${titleOf(part)} and ${titleOf(other)}; remove one first.` }
    }
  }
  const now: Record<string, unknown> = { ...object.components }
  const parts: Parts['parts'] = []
  const notes: string[] = []
  let physics = false
  for (const part of [...needed, component]) {
    let value = part === component ? own : undefined
    if (value === undefined) {
      if (part !== component && startValue(part).needsChoice.length > 0) {
        return { refused: `Add ${titleOf(part)} to ${name} first.` }
      }
      if (part === 'Collider') {
        const fit = colliderFor(ctx, object, now, component)
        value = fit.value
        notes.push(...fit.notes)
      } else value = startValue(part).value
    }
    if (part === 'Collider') {
      if (object.components.Parent !== undefined) {
        value = childCollider(value)
        if (value === null) {
          return { refused: `${name} is a child, so it cannot have a rigid body; detach it from its parent first.` }
        }
      }
      physics ||= isSolidCollider(value)
    }
    physics ||= NEEDS_PHYSICS.has(part)
    now[part] = value
    parts.push({ component: part, value })
  }
  return { parts, physics, notes, added: needed.map(titleOf) }
}

/** The components a {@link Precondition} looks at. */
function holderOf(ctx: PlanContext, object: ObjectFacts, on: Precondition['on']) {
  if (on === 'self') return object.components
  const elements = Object.values(object.components) as ({ group?: EntityId | null } | undefined)[]
  const id =
    on === 'parent'
      ? (object.components.Parent as EntityId | undefined)
      : elements.find((c) => c?.group != null)?.group
  return id == null ? undefined : findObject(ctx, id)?.components
}

export function planAdd(
  ctx: PlanContext,
  component: string,
  targets: readonly EntityId[],
  options: AddOptions = {},
): Planned {
  const title = describeComponent(component, ctx.schemas[component]).title
  const gone = goneReason(ctx, targets)
  if (gone !== undefined) return { refused: gone }
  const objects = targets.map((t) => findObject(ctx, t)).filter((o): o is ObjectFacts => o !== undefined)
  if (objects.length === 0) return { refused: 'Select an object first.' }
  const without = objects.filter((o) => o.components[component] === undefined)
  if (without.length === 0) {
    return { refused: `${objectsText(ctx, targets)} already has ${quoted(title)}; change it in the Inspector.` }
  }

  const start = startValue(component)
  let own: unknown
  if (start.needsChoice.length > 0) {
    own = start.value
    for (const choice of start.needsChoice) {
      const chosen = options.choices?.[choice.pointer]
      if (chosen === undefined) return { refused: choice.ask }
      own = withChoice(own, choice.pointer, chosen)
    }
  }

  const ops: PlanOp[] = []
  const notes = new Set<string>()
  const added = new Set<string>()
  let physics = false
  for (const object of without) {
    const taken = partsFor(ctx, object, component, own)
    if ('refused' in taken) return taken
    physics ||= taken.physics
    taken.notes.forEach((n) => notes.add(n))
    taken.added.forEach((n) => added.add(n))
    for (const part of taken.parts) ops.push({ op: 'set', entity: object.entity, ...part })
  }
  if (without.length < objects.length) {
    notes.add(`${objects.length - without.length} of them already had ${quoted(title)} and were left as they were.`)
  }
  if (added.size > 0) notes.add(`Also added ${[...added].join(' and ')}, which ${quoted(title)} needs.`)

  const scene = physics ? physicsFor(ctx) : {}
  if ('refused' in scene) return scene
  if (scene.note !== undefined) notes.add(scene.note)
  return {
    label: `Add ${title} to ${objectsText(ctx, without.map((o) => o.entity))}`,
    ops,
    ...(scene.settings === undefined ? {} : { settings: scene.settings }),
    notes: [...notes],
  }
}

/** Add Collider: fitted to each object, with what the scene needs for it. */
export function planAddCollider(ctx: PlanContext, targets: readonly EntityId[]): Planned {
  return planAdd(ctx, 'Collider', targets)
}

export function planRemove(ctx: PlanContext, component: string, targets: readonly EntityId[]): Planned {
  const titleOf = (name: string) => describeComponent(name, ctx.schemas[name]).title
  const title = titleOf(component)
  const gone = goneReason(ctx, targets)
  if (gone !== undefined) return { refused: gone }
  const having = targets
    .map((t) => findObject(ctx, t))
    .filter((o): o is ObjectFacts => o !== undefined && o.components[component] !== undefined)
  if (having.length === 0) return { refused: `There is no ${quoted(title)} to remove; select an object that has it.` }
  const notes = new Set<string>()
  for (const object of having) {
    for (const other of Object.keys(object.components)) {
      if (NEEDS.get(other)?.some((n) => n.component === component)) {
        notes.add(`${quoted(titleOf(other))} will not work without it.`)
      }
    }
    for (const user of ctx.objects) {
      for (const name of Object.keys(user.components)) {
        const condition = PRECONDITIONS.get(name)
        if (condition === undefined || !condition.any.includes(component)) continue
        if (holderOf(ctx, user, condition.on) !== object.components) continue
        if (condition.any.some((c) => c !== component && object.components[c] !== undefined)) continue
        const where = user === object ? '' : ` on ${user.name ?? 'another object'}`
        notes.add(`${quoted(titleOf(name))}${where} will not work without it.`)
      }
    }
  }
  return {
    label: `Remove ${title} from ${objectsText(ctx, having.map((o) => o.entity))}`,
    ops: having.map((o) => ({ op: 'remove' as const, entity: o.entity, component })),
    notes: [...notes],
  }
}
