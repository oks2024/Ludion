// The way out when the engine will not write a scene over a file because it would not open. Pure.

import type { DiagnosticView } from '../viewer/diagnostic';
import type { ChoiceButton, ChoiceRequest } from './choice';
import { alsoBaseLost, alsoChanged } from './saveResult';

const sentence = (text: string): string => (/[.!?]$/.test(text) ? text : `${text}.`);

/** `copy` is null when no name for one could be found. Writing over `path` is never what Enter
 *  presses. */
export function unloadableQuestion(path: string, copy: string | null, view: DiagnosticView): ChoiceRequest {
  const lines = [
    `Nothing was written to ${path}.`,
    sentence(view.message),
    copy === null
      ? 'A copy is not offered: no free file name for one could be found.'
      : `Save a copy writes everything to ${copy}, which will not open either until this is repaired, and leaves ${path} as it is.`,
    `Replace anyway writes over ${path}.`,
  ];
  if (alsoChanged(view)) {
    lines.push('The file also changed on disk. Replace anyway overwrites that change too.');
  }
  if (alsoBaseLost(view)) {
    lines.push('Replace anyway also drops its link to the base scene.');
  }
  const buttons: ChoiceButton[] = [
    ...(copy === null ? [] : [{ id: 'copy', label: 'Save a copy' }]),
    { id: 'replace', label: 'Replace anyway' },
    { id: 'cancel', label: 'Cancel' },
  ];
  return {
    title: 'This scene would not open again',
    message: lines.join(' '),
    buttons,
    cancel: 'cancel',
    initial: copy === null ? 'cancel' : 'copy',
  };
}
