// What a change of client does to the state the save path reads. Pure.

import type { CompareHolds, EngineLink } from '../editor/compare';
import { nextStart, type StartFrame } from './playedWorld';

export interface SaveState {
  readonly start: StartFrame;
  readonly epoch: number;
}

/** `link` is null while there is no client; `lastFrame` is the last one seen before the change. */
export function clientChanged(
  before: SaveState,
  holds: CompareHolds,
  link: EngineLink | null,
  lastFrame: number | null,
): SaveState {
  holds.connect(link, lastFrame);
  if (link !== null) {
    // A failure here is reported by the save that needs the restore.
    holds.retry().catch(() => {});
  }
  return { start: nextStart(before.start, { type: 'connected' }), epoch: before.epoch + 1 };
}
