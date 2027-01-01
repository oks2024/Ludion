// Putting an asset into the open scene: what to spawn, whether it can be, and where.

import type { Command } from '@ludion/protocol'
import { freeInstanceName, placePrefab } from '../../../editor/prefab-place.ts'
import { spawnArchetype } from '../../../editor/entity-ops.ts'
import { mutationToEntries } from '../../../editor/mutations.ts'
import type { CallFn, EntityId, UndoEntry } from '../../../editor/undo.ts'

export type Vec3 = readonly [number, number, number]

export type Placement =
  | {
      readonly kind: 'object'
      readonly name: string
      readonly components: Readonly<Record<string, unknown>>
      /** The height in metres of the object's origin above the ground. */
      readonly lift?: number
    }
  | { readonly kind: 'prefab'; readonly path: string }
  | { readonly kind: 'none'; readonly reason: string }

const OUTSIDE =
  'This file is outside the folder that scenes can use. Move it next to your scenes.'

const SHAPES: Readonly<Record<string, string>> = {
  voxel: 'voxel',
  assembly: 'assembly',
  mesh: 'asset',
}

export function placementFor(
  asset: { readonly path?: string; readonly kind: string; readonly name: string },
  /** An image's size in pixels. */
  picture?: { readonly width: number; readonly height: number },
): Placement {
  const { path, kind, name } = asset
  if (path === undefined) return { kind: 'none', reason: OUTSIDE }
  if (kind in SHAPES) {
    return { kind: 'object', name, components: { Mesh: { shape: { [SHAPES[kind]]: path } } } }
  }
  if (kind === 'prefab') return { kind: 'prefab', path }
  if (kind === 'image') {
    // A metre tall, in the picture's proportions, standing on the ground.
    const size = picture && [picture.width / picture.height, 1]
    const sprite = size ? { texture: path, size } : { texture: path }
    return { kind: 'object', name, components: { Sprite: sprite }, lift: 0.5 }
  }
  return { kind: 'none', reason: 'This kind of file cannot be placed in a scene by itself.' }
}

/** The parts of the window's state that decide whether placing is possible. */
export interface PlaceState {
  readonly session: {
    readonly client: unknown
    readonly mode: string
    readonly playBusy: boolean
  }
  readonly scene: {
    readonly work: { readonly savePath: string }
    readonly generator: { readonly kind: string }
  }
}

/** Why the asset cannot be placed now; null when it can. */
export function placeBlock({ session, scene }: PlaceState, placement: Placement): string | null {
  if (placement.kind === 'none') return placement.reason
  if (session.client === null) return 'Run the game first.'
  if (session.mode !== 'edit' || session.playBusy) return 'Stop the game first.'
  if (scene.work.savePath === '') return 'Open a scene first.'
  const generator = scene.generator.kind
  if (generator === 'generated') return 'This scene is made by a recipe. Change the recipe instead.'
  if (generator === 'error') return 'The scene file could not be read. Open the scene again.'
  if (generator === 'unknown') return 'Wait until the scene is ready.'
  return null
}

const centimetres = (value: number) => Math.round(value * 100) / 100 + 0

/** Where the view ray meets the ground if that is near, else a point a little way along it. */
export function groundAhead(pose: { readonly translation: Vec3; readonly rotation: Vec3 }): Vec3 {
  const [pitch, yaw] = pose.rotation.map((degrees) => (degrees * Math.PI) / 180)
  // The view direction, -Z, turned by the engine's Euler XYZ order.
  const ahead = [
    -Math.sin(yaw),
    Math.sin(pitch) * Math.cos(yaw),
    -Math.cos(pitch) * Math.cos(yaw),
  ]
  const ground = -pose.translation[1] / ahead[1]
  const distance = ground > 0 && ground <= 30 ? ground : 5
  const [x, y, z] = pose.translation.map((from, i) => centimetres(from + ahead[i] * distance))
  return [x, y, z]
}

async function liveNames(call: CallFn): Promise<string[]> {
  const command: Command = {
    method: 'query.entities',
    params: { filter: ['Name'], include: ['Name'] },
  }
  const body = (await call(command)) as {
    entities?: readonly { components?: { Name?: unknown } }[]
  }
  return (body.entities ?? []).flatMap(({ components }) =>
    typeof components?.Name === 'string' ? [components.Name] : [],
  )
}

export interface Placed {
  /** One step of undo. */
  readonly entries: UndoEntry[]
  readonly entity: EntityId | null
}

/** Spawns `placement` at `at`. Rejects with the engine's refusal, having recorded nothing. */
export async function place(
  call: CallFn,
  placement: Exclude<Placement, { kind: 'none' }>,
  at: Vec3,
): Promise<Placed> {
  if (placement.kind === 'prefab') {
    const { entries, first } = await placePrefab(placement.path, at, call)
    return { entries, entity: first }
  }
  const [x, y, z] = at
  const command: Command = {
    method: 'entity.spawn',
    params: {
      name: freeInstanceName(placement.name, await liveNames(call)),
      components: {
        ...placement.components,
        Transform: {
          translation: [x, centimetres(y + (placement.lift ?? 0)), z],
          rotation: [0, 0, 0],
          scale: [1, 1, 1],
        },
      },
    },
  }
  const { records, newEntity, error } = await spawnArchetype(command, call)
  if (error !== undefined) throw error
  return { entries: records.flatMap(mutationToEntries), entity: newEntity ?? null }
}
