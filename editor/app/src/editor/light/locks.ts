// Which of the Lighter's write targets a based scene inherits. A locked card is read-only and says
// which layer file authored its entity; `null` means the entity is the scene's own (or there is no
// base), so the card edits as it always did.

import { inheritedFrom, type SceneBase } from '../scene-base';
import type { EntityId } from '../undo';

export interface LighterLocks {
  readonly target: string | null;
  readonly sun: string | null;
  readonly selection: string | null;
}

export const NO_LOCKS: LighterLocks = { target: null, sun: null, selection: null };

/** The layer file behind each card's entity, or `null` when that card is editable. */
export function lighterLocks(
  sceneBase: SceneBase | null,
  entities: {
    readonly target: EntityId | null;
    readonly sun: EntityId | null;
    readonly selection: EntityId | null;
  },
): LighterLocks {
  return {
    target: inheritedFrom(sceneBase, entities.target),
    sun: inheritedFrom(sceneBase, entities.sun),
    selection: inheritedFrom(sceneBase, entities.selection),
  };
}

/** Whether an A/B hold may start: it patches the GI volume, so a locked target refuses it. */
export function canHold(locks: LighterLocks): boolean {
  return locks.target === null;
}
