// A box that holds text it could not read keeps it, and nothing of it is sent (`FieldWidgets.tsx`). A
// save or a Play beside it would leave out what was typed without saying so, so both ask here first.

import { flushSync } from 'react-dom';

export type FieldLeft = 'none' | 'marked' | 'left';

/** Leaves the focused field that commits when left, if there is one: `marked` when its text is not
 *  valid, `left` otherwise. Flushed, so that the mark is there on return. `scene` passes over a view
 *  with an engine of its own. */
export function leaveField(only?: 'scene'): FieldLeft {
  const field = document.activeElement;
  if (!(field instanceof HTMLElement) || field.dataset.commitsOnBlur === undefined) return 'none';
  if (only === 'scene' && field.closest('[data-own-engine]') !== null) return 'none';
  flushSync(() => field.blur());
  return field.getAttribute('aria-invalid') === 'true' ? 'marked' : 'left';
}

export interface RejectedField {
  readonly element: HTMLElement;
  /** The field's path in its component. */
  readonly name: string;
}

/** The first such field of the page. A view marked `data-own-engine` edits another world than the
 *  scene's, so its fields are not looked at. */
export function rejectedField(): RejectedField | null {
  for (const element of document.querySelectorAll<HTMLElement>('[data-commits-on-blur][aria-invalid="true"]')) {
    if (element.closest('[data-own-engine]') === null) return { element, name: element.dataset.field ?? '' };
  }
  return null;
}

export function notValid(refused: 'Not saved' | 'Not played', name: string): string {
  const field = name === '' ? 'a field' : `\`${name}\``;
  return `${refused}: ${field} holds something that is not valid. Correct it, or press Escape in it.`;
}
