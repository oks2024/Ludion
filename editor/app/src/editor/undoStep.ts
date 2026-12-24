// What one Ctrl+Z or Ctrl+Y does and what the app must then do about it. The caller only applies it.

import { toDiagnostic, type DiagnosticView } from '../viewer/diagnostic';
import { loadEntityRefs, type EntityRefIndex } from './entityRefs';
import { type CallFn, type Remap, type UndoHistory, type executeUndo, stepDiagnostic } from './undo';

export interface UndoStepReport {
  /** False on an empty stack: nothing to show or change. */
  readonly stepped: boolean;
  readonly diagnostic: DiagnosticView | null;
  /** The world changed, so the scene is unsaved, whether or not the step succeeded. */
  readonly edited: boolean;
  /** Respawned ids, for the selection and for later writes. */
  readonly remaps: readonly Remap[];
  readonly refs: EntityRefIndex;
}

export async function runUndoStep(history: UndoHistory, step: typeof executeUndo, call: CallFn): Promise<UndoStepReport> {
  const nothing: UndoStepReport = { stepped: false, diagnostic: null, edited: false, remaps: [], refs: new Map() };
  if (history.entityRefs === null) {
    try {
      history.setEntityRefs(await loadEntityRefs(call));
    } catch (err) {
      return { ...nothing, stepped: true, diagnostic: toDiagnostic(err) };
    }
  }
  const refs = history.entityRefs ?? nothing.refs;
  const result = await step(history, call);
  if (result === null) return nothing;
  return {
    stepped: true,
    diagnostic: stepDiagnostic(result),
    edited: result.ok || result.landed === true,
    remaps: result.remaps ?? [],
    refs,
  };
}
