// Reading a `scene.save` outcome: the refusals the editor answers and the checker findings a
// successful save carries. Pure, so the SessionStrip's branches are testable without React.

import type { ResponseBody } from '@ludion/protocol';
import { fromWire, type DiagnosticView } from '../viewer/diagnostic';

/** The engine's refusal when the destination differs from what this session last loaded or saved. */
export const SCENE_SAVE_CONFLICT_CODE = 'L3058';

export function isSaveConflict(view: DiagnosticView): boolean {
  return view.code === SCENE_SAVE_CONFLICT_CODE;
}

/** The engine's refusal when it no longer knows which entities the scene inherits from its base. */
export const SCENE_SAVE_BASE_LOST_CODE = 'L3060';

export function isBaseLost(view: DiagnosticView): boolean {
  return view.code === SCENE_SAVE_BASE_LOST_CODE;
}

/** The engine's refusal when the scene it would write over `path` would not load. */
export const SCENE_SAVE_UNLOADABLE_CODE = 'L3061';

export function isUnloadable(view: DiagnosticView): boolean {
  return view.code === SCENE_SAVE_UNLOADABLE_CODE;
}

const related = (view: DiagnosticView, code: string): boolean => view.related?.some((d) => d.code === code) === true;

/** Whether the refusal found the destination changed on disk, as its own finding or beside it. */
export function alsoChanged(view: DiagnosticView): boolean {
  return isSaveConflict(view) || related(view, SCENE_SAVE_CONFLICT_CODE);
}

/** A conflict whose new text will not load either: the file on disk does not parse as a scene. */
export function isUnloadableConflict(view: DiagnosticView): boolean {
  return isSaveConflict(view) && related(view, SCENE_SAVE_UNLOADABLE_CODE);
}

/** Whether an unloadable refusal also found the base record gone. */
export function alsoBaseLost(view: DiagnosticView): boolean {
  return related(view, SCENE_SAVE_BASE_LOST_CODE);
}

/** The one finding to show after a successful save: an error over a warning, with the count in the
 *  message when there are several. Null when the save was clean. */
export function saveFindings(body: ResponseBody): DiagnosticView | null {
  const list = body.kind === 'scene_saved' ? (body.diagnostics ?? []) : [];
  if (list.length === 0) {
    return null;
  }
  const pick = list.find((d) => d.severity !== 'warning') ?? list[0];
  if (pick === undefined) {
    return null;
  }
  const view = fromWire(pick);
  return list.length === 1 ? view : { ...view, message: `${view.message} (${list.length} findings)` };
}
