// The way out when a based scene can no longer be saved: write the whole world to a new file. Pure.

import type { DiagnosticView } from '../viewer/diagnostic';
import type { ChoiceRequest } from './choice';

// The host's file systems may ignore letter case.
const key = (path: string): string => path.replaceAll('\\', '/').toLowerCase();

export function isTaken(path: string, taken: readonly string[]): boolean {
  return taken.some((other) => key(other) === key(path));
}

/** `a.yaml`, then `a-full.yaml`, `a-full-2.yaml`, ... beside it: the first name that is neither in
 *  `taken` nor `path` itself. A copy of a copy counts on from the same stem. */
export function freeCopyPath(path: string, taken: readonly string[]): string {
  const stem = path.replace(/\.ya?ml$/i, '').replace(/(?<=[^\\/])-full(-\d+)?$/i, '');
  const used = [...taken, path];
  let copy = `${stem}-full.yaml`;
  for (let n = 2; isTaken(copy, used); n += 1) {
    copy = `${stem}-full-${n}.yaml`;
  }
  return copy;
}

export function fullCopyQuestion(original: string, copy: string): ChoiceRequest {
  return {
    title: 'Save a full copy?',
    message:
      'The game was restarted or restored, so the editor can no longer tell which objects come from a base scene, ' +
      `and the game will not write over ${original}. ` +
      `Save a full copy writes everything to ${copy}, with no link to a base; ${original} stays as it is.`,
    buttons: [
      { id: 'copy', label: 'Save a full copy' },
      { id: 'cancel', label: 'Cancel' },
    ],
    cancel: 'cancel',
  };
}

/** What to show after a copy: where it went, ahead of nothing or behind the save's finding. */
export function savedCopyNotice(findings: DiagnosticView | null, copy: string): DiagnosticView {
  const where = `Saved a full copy to ${copy}. Save now writes that file.`;
  return findings === null
    ? { code: null, message: where, help: null }
    : { ...findings, message: `${findings.message} ${where}` };
}
