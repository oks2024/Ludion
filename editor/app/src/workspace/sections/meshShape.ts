// What `Mesh.shape` holds: a built-in shape as a bare word, or one file under the key of its kind
// (`ludion docs components`). A file's path is the one `asset.list` gives, relative to the content
// root.

import type { AssetRef } from '../assets.ts'
import type { ExtraChoice } from '../pickers/choices.ts'

export const MODEL_KINDS: readonly string[] = ['mesh', 'voxel', 'assembly']

export const BUILT_IN: readonly ExtraChoice[] = [
  { value: 'cube', label: 'Cube', icon: 'cube' },
  { value: 'sphere', label: 'Sphere', icon: 'cube' },
  { value: 'plane', label: 'Flat square', icon: 'cube' },
]

interface Held {
  asset?: string
  voxel?: string
  assembly?: string
  assembly_part?: { assembly?: string; part?: string }
}

/** What the picker shows as chosen: the word or the file's path. */
export function chosenModel(shape: unknown): string | null {
  if (typeof shape === 'string') return shape
  if (typeof shape !== 'object' || shape === null) return null
  const held = shape as Held
  return held.asset ?? held.voxel ?? held.assembly ?? held.assembly_part?.assembly ?? null
}

/**
 * The shape for `choice`: a whole model, never one part carried over. `undefined` while the list
 * does not say what kind of file it is.
 */
export function shapeFor(choice: string, assets: readonly AssetRef[]): unknown {
  if (BUILT_IN.some((shape) => shape.value === choice)) return choice
  const kind = assets.find((asset) => asset.path === choice)?.kind
  if (kind === undefined) return undefined
  if (kind === 'voxel') return { voxel: choice }
  return kind === 'assembly' ? { assembly: choice } : { asset: choice }
}
