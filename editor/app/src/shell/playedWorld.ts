// Whether the world has run since it was last equal to the scene file: saving a played world writes
// everything the game moved over the authored level. Frames are the sim frame that replies and
// events both carry, which advances exactly when a tick runs.

import type { SceneChangedData } from '@ludion/protocol';

/** The frame at which the world and the file were last known equal; `null` when nobody knows. */
export type StartFrame = number | null;

export type StartEvent =
  | { readonly type: 'changed'; readonly kind: SceneChangedData['kind']; readonly frame: number | null }
  | { readonly type: 'saved'; readonly frame: number | null }
  /** The human accepted writing the world as it stood on this frame. */
  | { readonly type: 'confirmed'; readonly frame: number }
  | { readonly type: 'connected' };

export function worldPlayed(start: StartFrame, now: number): boolean {
  return start === null ? now > 0 : now !== start;
}

export function nextStart(start: StartFrame, event: StartEvent): StartFrame {
  if (event.type === 'saved' || event.type === 'confirmed') {
    return event.frame;
  }
  if (event.type === 'connected') {
    return null;
  }
  switch (event.kind) {
    case 'load':
      return event.frame;
    // Our own save is taken from its reply: the event is stamped after it, maybe a tick later.
    case 'save':
      return start;
    case 'restore':
    case 'switch':
    case 'checkpoint_restore':
      return null;
  }
}
