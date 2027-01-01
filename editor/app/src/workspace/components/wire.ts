// Stand-ins for the engine's `edit.apply` and `scene.settings`, which the generated protocol types
// do not have. The generated types replace this file.

import type { EntityId } from '../../editor/undo'

/** One change of an `edit.apply` batch. */
export type EditOp =
  | { op: 'set'; entity: EntityId; component: string; pointer?: string; value: unknown }
  | { op: 'remove'; entity: EntityId; component: string }
  | { op: 'spawn'; components: Record<string, unknown>; name?: string; presentation?: boolean; was?: EntityId }
  | { op: 'destroy'; entity: EntityId }

/** The blocks `scene.settings` replaces; `null` removes one. */
export interface SceneSettings {
  physics?: Record<string, unknown> | null
}
