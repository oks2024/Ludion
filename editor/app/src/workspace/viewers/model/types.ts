// What a model file holds, as the model viewer shows it.

import type { AssetRef } from '../../assets.ts'

export type { AssetRef }

export interface ModelClip {
  readonly name: string // what Animation.clip takes
  readonly file: string // project-relative
  readonly length: number // played seconds
  readonly loops: boolean
  readonly events: readonly { readonly time: number; readonly name: string }[] // played seconds
}

export interface ModelPart {
  readonly name: string // unique; the engine's name of it
  readonly label: string // on screen
  readonly depth: number
  readonly draws: boolean // has geometry of its own
  /** Voxel assembly only: where the part's own geometry sits from its socket. */
  readonly offset?: readonly [number, number, number]
}

export type StageSubject =
  | { readonly kind: 'mesh'; readonly mesh: Readonly<Record<string, unknown>> } // a whole Mesh value
  | { readonly kind: 'prefab'; readonly path: string }

export type PartsKind = 'assembly' | 'joints' | 'entities' | 'none'

export interface ModelDescription {
  readonly typeLabel: string
  readonly subject: StageSubject | null // null: nothing to show, `why` says it
  readonly why: string | null
  readonly partsKind: PartsKind
  readonly parts: readonly ModelPart[] // tree order, depth first
  readonly clips: readonly ModelClip[] // authored order
  readonly cells: readonly [number, number, number] | null
  /** Metres for one cell, when the file declares it. */
  readonly cellSize: number | null
  readonly colours: readonly { readonly css: string; readonly title: string }[]
  readonly rows: readonly { readonly label: string; readonly value: string }[]
  /** Parts of a prefab that hold a ParticleEmitter, in file order. */
  readonly emitters: readonly string[]
  /** Content-root paths the engine must read again when this changed. */
  readonly reload: readonly string[]
}
