// What an action is going to do, worked out from what the window already knows. Nothing here talks
// to the engine: `runPlan` does.

import type { EntityRefIndex } from '../../editor/entityRefs'
import type { EntityId } from '../../editor/undo'
import type { Euler, Vec3 } from './pose.ts'
import type { SceneSettings } from './wire.ts'

export interface ObjectFacts {
  readonly entity: EntityId
  readonly name: string | null
  readonly components: Readonly<Record<string, unknown>>
}

export interface SceneFacts {
  /** The scene's path: what tells one scene from another. */
  readonly id: string
  /** A new value each time a scene is loaded: entity ids mean nothing across loads. */
  readonly load: string
  /** Whether the scene has a `physics:` block. */
  readonly physics: boolean | 'unknown'
  /** The source file of a generated scene, which cannot be written. */
  readonly generatedFrom: string | null
  /** The scene this one inherits from. */
  readonly base: string | null
  /** The two axes a flat scene plays on, when known. */
  readonly plane: 'xy' | 'xz' | null
}

export interface Bounds {
  readonly min: Vec3
  readonly max: Vec3
}

export interface SizeFacts {
  /** The model file's own size in metres (`asset.list` `summary.size`). */
  readonly asset?: Vec3
  /** The object's box in the world (`render.bounds` `world_aabb`). */
  readonly bounds?: Bounds
}

export interface PlanContext {
  readonly objects: readonly ObjectFacts[]
  readonly scene: SceneFacts
  /** `engine.describe`'s component schemas. */
  readonly schemas: Readonly<Record<string, unknown>>
  readonly refs: EntityRefIndex
  sizeOf?(entity: EntityId): SizeFacts
}

/** An entity that is there, or one an earlier `spawn` of this plan makes. */
export type Target = EntityId | { readonly key: string }

export type PlanOp =
  | { op: 'set'; entity: Target; component: string; value: unknown }
  | { op: 'remove'; entity: EntityId; component: string }
  | {
      op: 'spawn'
      key: string
      /** The id the copy was taken from, which says which id range the new one comes from. */
      from: EntityId
      components: Record<string, unknown>
      /** Values naming other objects of this plan: `path` inside `component` takes the id of `key`. */
      links: readonly Link[]
    }

export interface Link {
  readonly component: string
  readonly path: readonly string[]
  readonly key: string
}

export interface Plan {
  /** The undo step's name. */
  readonly label: string
  readonly ops: readonly PlanOp[]
  readonly settings?: SceneSettings
  /** Plain sentences worth telling the user. */
  readonly notes: readonly string[]
}

export interface Refusal {
  /** Why not, and what to do next. */
  readonly refused: string
}

export type Planned = Plan | Refusal

export function isRefusal(planned: Planned): planned is Refusal {
  return 'refused' in planned
}

export function sameEntity(a: EntityId, b: EntityId): boolean {
  return a.index === b.index && a.generation === b.generation
}

export function entityKey(e: EntityId): string {
  return `${e.index}:${e.generation}`
}

export function findObject(ctx: PlanContext, entity: EntityId): ObjectFacts | undefined {
  return ctx.objects.find((o) => sameEntity(o.entity, entity))
}

/** Why a plan cannot reach `targets`: one of them is not in what was read. */
export function goneReason(ctx: PlanContext, targets: readonly EntityId[]): string | undefined {
  return targets.some((t) => findObject(ctx, t) === undefined)
    ? 'The selected object is no longer in the scene. Select it again.'
    : undefined
}

/** A component's title as it stands inside a sentence. */
export function quoted(title: string): string {
  return `"${title}"`
}

/** "crate-1", or "3 objects". */
export function objectsText(ctx: PlanContext, entities: readonly EntityId[]): string {
  if (entities.length !== 1) return `${entities.length} objects`
  return findObject(ctx, entities[0]!)?.name ?? 'object'
}

export type { Euler, Vec3 }
