// A verb reads the recipe off the disk, so it starts only once the form's text is there.

import type { FlushResult } from '../systems/syncedFile';

const REASONS: Readonly<Record<Exclude<FlushResult, 'landed'>, string>> = {
  held:
    'Not started: your latest edits are not saved. Choose Reload or Keep mine, or fix the problem ' +
    'shown above, then try again.',
  failed:
    'Not started: your latest edits could not be saved. Fix the problem shown above, then try again.',
};

/** Throws the sentence to show, unless the text is on disk. */
export function requireSaved(result: FlushResult): void {
  if (result !== 'landed') {
    throw new Error(REASONS[result]);
  }
}
