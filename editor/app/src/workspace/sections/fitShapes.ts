// The collider each selected object would get from its size, and why one gets none. A fit keeps
// what the designer chose: flat or 3D, the kind of shape, sensor and layer.

import type { EntityId } from '../../editor/undo'
import { childCollider, isSolidCollider, physicsFor } from '../components/actions.ts'
import { fitCollider } from '../components/fitCollider.ts'
import { findObject, type ObjectFacts, type PlanContext } from '../components/plan.ts'
import { compose, localPose, type Pose } from '../components/pose.ts'
import {
  DEFAULT_SHAPE,
  isFlatKind,
  sameShape,
  shapeOf,
  simpleShape,
  sizeText,
  widthsOf,
} from './colliderShapes.ts'

export interface ShapeFit {
  /** `''` when some object's movement must change with its shape, else `/shape`. */
  readonly pointer: '' | '/shape'
  /** One per object, in their order, for `pointer`; `undefined` leaves that object alone. */
  readonly values: readonly unknown[]
  /** Each written object's whole collider, as it will be. */
  readonly colliders: readonly unknown[]
  /** Sentences to show. */
  readonly notes: readonly string[]
}

interface One {
  readonly collider?: Record<string, unknown>
  readonly moved?: boolean
  readonly notes: readonly string[]
}

/** What makes the fitter pick a capsule, and a movement of its own. */
const CHARACTER = ['NavAgent', 'PatrolFollower', 'Animation']

const HAND_MADE: Readonly<Record<string, string>> = {
  compound: 'a shape made of several parts',
  convex: 'a shape of wrapped points',
  mesh: 'the exact shape of a model',
  heightfield: 'a terrain grid',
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

/** The two axes a flat collider of this object lies on. */
function planeOf(ctx: PlanContext, object: ObjectFacts): 'xy' | 'xz' {
  if (ctx.scene.plane !== null) return ctx.scene.plane
  const { Sprite, Mesh, Transform } = object.components as {
    Sprite?: { billboard?: boolean }
    Mesh?: unknown
    Transform?: unknown
  }
  // A sprite tipped onto the ground plays on it.
  if (Sprite !== undefined && Sprite.billboard !== true && Mesh === undefined) {
    return Math.abs(localPose(Transform).rotation[1][1]) < 1e-6 ? 'xz' : 'xy'
  }
  const orthographic = ctx.objects.some((o) => {
    const camera = o.components.Camera as { projection?: { type?: string } } | undefined
    return camera?.projection?.type === 'orthographic'
  })
  return orthographic && !ctx.objects.some((o) => o.components.Mesh !== undefined) ? 'xy' : 'xz'
}

function noSize(object: ObjectFacts, name: string): string {
  const mesh = object.components.Mesh as { shape?: unknown } | undefined
  return mesh === undefined
    ? `${name} has no known size, so there is nothing to fit to. Give it a model or a sprite, or type the size below.`
    : `The size of ${name}'s model could not be read. Press Fit again in a moment, or type the size below.`
}

function fitOne(ctx: PlanContext, entity: EntityId): One {
  const object = findObject(ctx, entity)
  if (object === undefined) return { notes: ['The object is no longer in the scene. Select it again.'] }
  const name = object.name ?? 'The object'
  const current = (object.components.Collider ?? {}) as Record<string, unknown>
  const held = simpleShape(current.shape)
  const plain = Object.fromEntries(Object.entries(object.components).filter(([name]) => !CHARACTER.includes(name)))
  // A shape of a chosen kind is cut from the object's box, not from the one the fitter would pick.
  const fit = fitCollider({
    components: held === null ? object.components : plain,
    pose: worldPose(ctx, object),
    size: ctx.sizeOf?.(entity) ?? {},
    flat: held !== null && isFlatKind(held.kind) ? planeOf(ctx, object) : null,
  })
  if (fit.from === 'default') return { notes: [noSize(object, name)] }

  const made = simpleShape(fit.value.shape)!
  const shape = held === null ? (fit.value.shape as object) : shapeOf(held.kind, widthsOf(made), made.offset)
  // The shared fitter words its advice for Add.
  const notes = fit.notes
    .filter((note) => held === null || !note.startsWith('The sphere is stretched'))
    .map((note) => note.replace('add the collider again', 'press Fit to object again'))
  if (held === null) {
    const [kind = ''] = Object.keys(current.shape as object)
    notes.push(`${name} had ${HAND_MADE[kind] ?? 'a shape made by hand'}; press Undo to bring it back.`)
  }

  const wanted = { ...current, shape }
  const collider = (object.components.Parent === undefined ? wanted : childCollider(wanted)) as Record<
    string,
    unknown
  > | null
  if (collider === null) {
    return { notes: [`${name} is a child, so it cannot have a rigid body; detach it from its parent first.`] }
  }
  const moved = collider !== wanted && collider.body !== current.body
  if (moved) notes.push(`${name} is a child, so its Movement is now “Moved by the game”.`)
  if (isSolidCollider(collider)) {
    const physics = physicsFor(ctx)
    if ('refused' in physics) return { notes: [physics.refused] }
    // A port writes the component only, so the scene's physics cannot be switched on here.
    if (physics.settings !== undefined) {
      return { notes: ['This scene has physics switched off. Switch it on in the World tab, then press Fit again.'] }
    }
    if (physics.note !== undefined) notes.push(physics.note)
  }
  if (!moved && sameShape(current.shape ?? DEFAULT_SHAPE, shape)) return { notes: [`${name} already fits.`] }
  return { collider, moved, notes }
}

export function fitShapes(ctx: PlanContext, entities: readonly EntityId[]): ShapeFit {
  const fits = entities.map((entity) => fitOne(ctx, entity))
  const notes = [...new Set(fits.flatMap((fit) => fit.notes))]
  const written = fits.filter((fit) => fit.collider !== undefined)
  if (written.length > 0) {
    notes.unshift(
      entities.length === 1
        ? sizeText(written[0]!.collider!.shape)
        : `Sized ${written.length} of ${entities.length} objects.`,
    )
  }
  const pointer = fits.some((fit) => fit.moved) ? '' : '/shape'
  const colliders = fits.map((fit) => fit.collider)
  return {
    pointer,
    values: pointer === '' ? colliders : fits.map((fit) => fit.collider?.shape),
    colliders,
    notes,
  }
}
